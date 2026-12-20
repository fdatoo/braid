use crate::{FlagsCommand, startup::instance_lock_error};
use braid_db::{Db, Flag, Mutation, Request};
use braid_db_sqlite::SqliteDb;
use braid_rt::{Clock, Rng};
use braid_types::{Actor, BraidComponent, RequestId};
use rt_tokio::{Executor, PrivateDir};
use std::{error::Error, io::Write, path::Path};

/// Manages flags using local filesystem authority on a stopped instance.
/// Does not bootstrap or upgrade the data directory.
pub fn admin_flags(
    data: &Path,
    command: FlagsCommand,
    mut output: impl Write,
) -> Result<(), Box<dyn Error>> {
    let owner = PrivateDir::open(data)?
        .try_lock_exclusive()
        .map_err(instance_lock_error)?;
    owner.root().open_dir("db")?;
    let executor = Executor::new()?;
    let rt = executor.handle();

    let lines = executor.block_on(async {
        let db = SqliteDb::open_existing(&rt, data).await?;
        let result: Result<_, Box<dyn Error>> = async {
            let snapshot = db.flag_snapshot().await?;
            match command {
                FlagsCommand::List => Ok(Flag::ALL
                    .iter()
                    .copied()
                    .map(|flag| {
                        let spec = flag.spec();
                        let version = snapshot.override_for(flag).map_or_else(
                            || "default".to_owned(),
                            |stored| stored.version.to_string(),
                        );
                        format!(
                            "{} {} default={} owner={} removal={} version={version}",
                            spec.name,
                            state(snapshot.enabled(flag)),
                            state(spec.default),
                            spec.owner,
                            spec.removal_milestone,
                        )
                    })
                    .collect()),
                FlagsCommand::Set { flag, enabled } => {
                    let mut entropy = [0; 10];
                    rt.fill_bytes(&mut entropy)?;
                    let mutation = Mutation {
                        actor: Actor::Braid {
                            component: BraidComponent::Settings,
                        },
                        request: Request {
                            id: RequestId::from_timestamp(rt.now(), entropy)?,
                        },
                    };
                    let expected = snapshot.override_for(flag).map(|stored| stored.version);
                    let commit = db
                        .set_feature_flag(mutation, flag.into(), expected, enabled)
                        .await?;
                    Ok(vec![format!(
                        "{} {} version={}",
                        flag.spec().name,
                        state(enabled),
                        commit.value,
                    )])
                }
            }
        }
        .await;
        let closed = db.close().await;
        let lines: Vec<String> = result?;
        closed?;
        Ok::<_, Box<dyn Error>>(lines)
    })?;
    drop(executor);
    drop(owner);

    for line in lines {
        writeln!(output, "{line}")?;
    }
    output.flush()?;
    Ok(())
}

fn state(enabled: bool) -> &'static str {
    if enabled { "on" } else { "off" }
}
