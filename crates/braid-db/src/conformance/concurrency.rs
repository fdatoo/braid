use super::*;

const FLAGS: [&str; 2] = ["conformance-alpha", "conformance-beta"];

/// Runs seeded races over two M0 flag keys and concurrent audit/outbox
/// readers. Each bounded history must have a serial witness that respects
/// actual invocation and response boundaries, including across waves.
///
/// Panics with the seed and the observed history if no witness exists.
pub async fn concurrent_m0_operations<D: Db + 'static>(
    rt: &impl Runtime,
    open: impl AsyncFn(TestClock) -> D,
    seed: u64,
) {
    eprintln!("M0 concurrency seed {seed}");
    let db = Arc::new(open(TestClock::new(rt)).await);
    let mut generator = Seed(seed);
    let mut state = Model::default();
    for round in 0..16 {
        let key = generator.pick(FLAGS.len());
        let mut ops = vec![
            Op::Set(key, state.version(key), generator.pick(2) == 0),
            Op::Set(key, state.version(key), generator.pick(2) == 0),
            Op::Set(1 - key, state.version(1 - key), generator.pick(2) == 0),
            Op::Get(key),
            Op::Audit(state.observer_page(&mut generator)),
            Op::Outbox(state.observer_page(&mut generator)),
        ];
        for index in (1..ops.len()).rev() {
            ops.swap(index, generator.pick(index + 1));
        }
        let calls = ops.into_iter().enumerate().map(|(i, op)| {
            let db = db.clone();
            async move {
                let metadata = mutation((round * 8 + i) as u64);
                let result = op.invoke(db.as_ref(), &metadata).await;
                Observed {
                    op,
                    metadata,
                    result,
                }
            }
        });
        let history = race_calls(rt, calls).await;
        state = witness(&state, &history, 0).unwrap_or_else(|| {
            panic!("no serial witness for seed {seed}, wave {round}:\n{history:#?}")
        });

        // All operations have returned. No completed write may remain
        // invisible here, and no failed write may appear in either log.
        for (key, name) in FLAGS.iter().enumerate() {
            assert_eq!(db.feature_flag(name).await.unwrap(), state.flags[key]);
        }
        assert_eq!(outbox_since(db.as_ref(), None).await, state.outbox);
        assert_eq!(audit_since(db.as_ref(), None).await, state.audit);
    }
}

#[derive(Debug)]
enum Op {
    Set(usize, Option<u64>, bool),
    Get(usize),
    Audit(PageRequest<OutboxSeq>),
    Outbox(PageRequest<OutboxSeq>),
}

#[derive(Debug)]
enum Answer {
    Set(Committed<u64>),
    Conflict,
    Get(Option<Versioned<bool>>),
    Audit(Page<AuditEntry, OutboxSeq>),
    Outbox(Page<OutboxEvent, OutboxSeq>),
}

impl Op {
    async fn invoke(&self, db: &impl Db, metadata: &Mutation) -> Answer {
        match *self {
            Op::Set(key, expected, value) => {
                match db
                    .set_feature_flag(metadata.clone(), FLAGS[key], expected, value)
                    .await
                {
                    Ok(commit) => Answer::Set(commit),
                    Err(DbError::Conflict) => Answer::Conflict,
                    Err(other) => panic!("unexpected CAS result: {other:?}"),
                }
            }
            Op::Get(key) => Answer::Get(db.feature_flag(FLAGS[key]).await.unwrap()),
            Op::Audit(ref page) => Answer::Audit(db.list_audit(page.clone()).await.unwrap()),
            Op::Outbox(ref page) => Answer::Outbox(db.read_outbox(page.clone()).await.unwrap()),
        }
    }
}

#[derive(Debug)]
struct Observed {
    op: Op,
    metadata: Mutation,
    result: Answer,
}

#[derive(Clone, Default)]
struct Model {
    flags: [Option<Versioned<bool>>; FLAGS.len()],
    used_versions: [Vec<u64>; FLAGS.len()],
    audit: Vec<AuditEntry>,
    outbox: Vec<OutboxEvent>,
}

impl Model {
    fn version(&self, key: usize) -> Option<u64> {
        self.flags[key].as_ref().map(|flag| flag.version)
    }

    fn observer_page(&self, generator: &mut Seed) -> PageRequest<OutboxSeq> {
        // Read from the most recent committed prefix, including the head.
        let overlap = generator.pick(3);
        let offset = self.outbox.len().saturating_sub(overlap);
        page(OutboxSeq::new(offset as i64), 1 + generator.pick(4) as u16)
    }

    fn accept(&mut self, observed: &Observed) -> bool {
        match (&observed.op, &observed.result) {
            (&Op::Set(key, expected, _), Answer::Conflict) => self.version(key) != expected,
            (&Op::Set(key, expected, value), Answer::Set(commit)) => {
                let next = seq(self.outbox.len() as i64 + 1);
                if self.version(key) != expected
                    || self.used_versions[key].contains(&commit.value)
                    || commit.seq != next
                {
                    return false;
                }
                self.flags[key] = Some(Versioned {
                    version: commit.value,
                    value,
                });
                self.used_versions[key].push(commit.value);
                let action = AuditAction::FeatureFlagSet(FLAGS[key].into());
                let Mutation { actor, request } = &observed.metadata;
                self.audit.push(AuditEntry {
                    seq: next,
                    request: *request,
                    recorded_at: time(NOW),
                    actor: actor.clone(),
                    action: action.clone(),
                    result: AuditResult::Applied,
                });
                self.outbox.push(OutboxEvent {
                    seq: next,
                    actor: actor.clone(),
                    kind: OutboxKind::Change(action),
                });
                true
            }
            (&Op::Get(key), Answer::Get(value)) => &self.flags[key] == value,
            (Op::Audit(cursor), Answer::Audit(result)) => visible_page(&self.audit, cursor, result),
            (Op::Outbox(cursor), Answer::Outbox(result)) => {
                visible_page(&self.outbox, cursor, result)
            }
            _ => false,
        }
    }
}

fn visible_page<T: PartialEq>(
    log: &[T],
    cursor: &PageRequest<OutboxSeq>,
    result: &Page<T, OutboxSeq>,
) -> bool {
    // Each modeled mutation writes both rows and no modeled event is pruned,
    // so an exclusive position is also the zero-based start index.
    let start = cursor.after.map_or(0, |seq| seq.get() as usize);
    let end = (start + usize::from(cursor.limit.get())).min(log.len());
    let next = (end < log.len()).then(|| seq(end as i64));
    log.get(start..end) == Some(result.items.as_slice()) && result.next == next
}

fn witness(state: &Model, history: &[Call<Observed>], used: u8) -> Option<Model> {
    if used.count_ones() as usize == history.len() {
        return Some(state.clone());
    }
    for (index, call) in history.iter().enumerate() {
        let bit = 1 << index;
        if used & bit != 0
            || history
                .iter()
                .enumerate()
                .any(|(i, predecessor)| used & (1 << i) == 0 && predecessor.returned < call.invoked)
        {
            continue;
        }
        let mut next = state.clone();
        if next.accept(&call.value)
            && let Some(valid) = witness(&next, history, used | bit)
        {
            return Some(valid);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn observation(invoked: usize, returned: usize, op: Op, result: Answer) -> Call<Observed> {
        Call {
            invoked,
            returned,
            value: Observed {
                op,
                result,
                metadata: mutation(invoked as u64),
            },
        }
    }

    #[test]
    fn stale_read_can_overlap_but_cannot_follow_a_completed_write() {
        let write = observation(
            1,
            3,
            Op::Set(0, None, true),
            Answer::Set(Committed {
                value: 1,
                seq: seq(1),
            }),
        );
        let mut read = observation(2, 5, Op::Get(0), Answer::Get(None));
        let mut history = [write, read];
        assert!(witness(&Model::default(), &history, 0).is_some());
        read = observation(4, 5, Op::Get(0), Answer::Get(None));
        history[1] = read;
        assert!(witness(&Model::default(), &history, 0).is_none());
    }

    #[test]
    fn cannot_explain_state_visible_before_its_outbox_row() {
        let write = observation(
            0,
            5,
            Op::Set(0, None, true),
            Answer::Set(Committed {
                value: 1,
                seq: seq(1),
            }),
        );
        let read = observation(
            1,
            2,
            Op::Get(0),
            Answer::Get(Some(Versioned {
                version: 1,
                value: true,
            })),
        );
        let outbox = observation(
            3,
            4,
            Op::Outbox(page(None, 1)),
            Answer::Outbox(Page {
                items: vec![],
                next: None,
            }),
        );
        assert!(witness(&Model::default(), &[write, read, outbox], 0).is_none());
    }
}
