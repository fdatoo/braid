use super::*;
use braid_db::Db;
use braid_rt::{Clock, Runtime};
use braid_types::Timestamp;
use futures_util::AsyncReadExt;
use std::{
    cell::RefCell,
    ffi::{CStr, OsStr},
    io::{self, Write},
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::{Mutex, OnceLock},
};

// The named unit-test driver also uses the post-sync and torn-page fault modes.
#[expect(
    dead_code,
    reason = "shared unit-test VFS also supports torn and post-sync cuts"
)]
#[path = "vfs.rs"]
mod vfs;
use vfs::{Call, Fault, File};

const CUT: i32 = 73;
static ROUTE: OnceLock<Route> = OnceLock::new();
static OPENED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

pub(super) fn install() {
    // This integration binary owns its SQLite registry. Only the isolated
    // cut child arms a device. Ordinary fixtures exercise the same callbacks.
    vfs::register(true);
}

pub(super) fn assert_wrapped(directory: &Path) {
    // SQLite may resolve symlinks in the temporary directory prefix.
    let root = directory.parent().unwrap().file_name().unwrap();
    let wal = Path::new(root)
        .join(directory.file_name().unwrap())
        .join("db/meta.db-wal");
    let mut opened = OPENED.lock().unwrap();
    let count = opened.len();
    opened.retain(|path| !path.ends_with(&wal));
    assert!(opened.len() < count, "VFS missed {}", wal.display());
}

struct Route {
    suffix: PathBuf,
    device: vfs::Device,
    wal_opens: AtomicUsize,
}

fn disk_for(name: &CStr, file: File) -> Option<vfs::Device> {
    let path = Path::new(OsStr::from_bytes(name.to_bytes()));
    if file == File::Wal {
        OPENED.lock().unwrap().push(path.to_owned());
    }
    let Some(route) = ROUTE.get() else {
        return Some(vfs::Device::default());
    };
    let leaf = match file {
        File::Main => "meta.db",
        File::Wal => "meta.db-wal",
    };
    if !path.ends_with(route.suffix.join(leaf)) {
        return Some(vfs::Device::default());
    }
    if file == File::Wal {
        route.wal_opens.fetch_add(1, Ordering::Relaxed);
    }
    Some(route.device.clone())
}

#[derive(Clone, Copy)]
struct At(Timestamp);

impl Clock for At {
    fn now(&self) -> Timestamp {
        self.0
    }

    fn monotonic_micros(&self) -> u64 {
        0
    }
}

async fn bytes(rt: &TokioRuntime, path: &Path) -> Vec<u8> {
    let mut bytes = Vec::new();
    rt.open_file(path)
        .await
        .unwrap_or_else(|error| panic!("open {}: {error}", path.display()))
        .read_to_end(&mut bytes)
        .await
        .unwrap();
    bytes
}

fn save(dir: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(bytes)?;
    file.persist(dir.join(name)).map_err(|error| error.error)?;
    Ok(())
}

struct CutPlan<'a> {
    destination: &'a Path,
    fault: Fault,
}

impl CutPlan<'_> {
    async fn arm(&self, fixture: &Fixture, timestamp: Timestamp, expected: String) {
        // The suite is between operations or waves. All successful prefix
        // replies and the oracle exist before we arm the next write.
        let live = fixture.directory.path().join("0/db");
        let rt = &fixture.rt;
        let main = bytes(rt, &live.join("meta.db")).await;
        let wal = bytes(rt, &live.join("meta.db-wal")).await;
        let destination = self.destination.join("db");
        rt.create_dir_all(&destination).await.unwrap();
        for name in ["stream.db", "search.db"] {
            save(&destination, name, &bytes(rt, &live.join(name)).await).unwrap();
        }
        save(self.destination, "expected", expected.as_bytes()).unwrap();
        save(
            self.destination,
            "clock",
            timestamp.as_unix_micros().to_string().as_bytes(),
        )
        .unwrap();

        let fault = self.fault;
        let disk = vfs::Disk::new(
            main,
            wal,
            move |_, point| {
                let call = match fault {
                    Fault::WriteError => Call::Write { page: true },
                    Fault::LoseUnsynced => Call::Sync { dirty_page: true },
                    _ => unreachable!("only cuts before a new commit is durable"),
                };
                (point.file == File::Wal && point.call == call).then_some(fault)
            },
            Some(Box::new(move |image| cut(&destination, image))),
        );
        let old = ROUTE.get().unwrap().device.lock().unwrap().replace(disk);
        assert!(old.is_none());
    }
}

fn cut(destination: &Path, image: vfs::Run) -> ! {
    if !image.hit {
        eprintln!("the fault VFS did not freeze the crash image");
        std::process::exit(74);
    }
    let finish = || -> io::Result<()> {
        save(destination, "meta.db", &image.main)?;
        if !image.wal.is_empty() {
            save(destination, "meta.db-wal", &image.wal)?;
        }
        save(
            destination,
            "cut",
            format!("{:?}", image.trace.last()).as_bytes(),
        )
    };
    if let Err(error) = finish() {
        eprintln!("writing crash image: {error}");
        std::process::exit(74);
    }
    // Do not return to SQLite or let the test harness interpret a panic as
    // success. The parent requires this exit code and opens only this image.
    std::process::exit(CUT)
}

#[test]
fn shared_conformance_recovers_vfs_cut() {
    let executor = Executor::new().unwrap();
    let rt = executor.handle();
    let seed = std::env::var("BRAID_SEED").unwrap_or_else(|_| "42".into());
    for family in ["sequential", "concurrent", "lifecycle", "sessions"] {
        let invoke = |destination: Option<&Path>| -> Output {
            let mut child = Command::new(std::env::current_exe().unwrap());
            child
                .args([
                    "--exact",
                    "crash::conformance_child",
                    "--ignored",
                    "--nocapture",
                ])
                .env("BRAID_VFS_FAMILY", family)
                .env("BRAID_SEED", &seed)
                .env_remove("BRAID_VFS_CUT");
            if let Some(destination) = destination {
                child.env("BRAID_VFS_CUT", destination);
            }
            child.output().unwrap()
        };
        let clean = invoke(None);
        assert!(
            clean.status.success()
                && String::from_utf8_lossy(&clean.stdout).contains("1 passed; 0 failed"),
            "{family} through VFS without a fault: {clean:?}"
        );

        let recovered = tempfile::tempdir().unwrap();
        let output = invoke(Some(recovered.path()));
        assert_eq!(output.status.code(), Some(CUT), "{family}: {output:?}");
        executor.block_on(async {
            let clock = bytes(&rt, &recovered.path().join("clock")).await;
            let clock = At(Timestamp::from_unix_micros(
                std::str::from_utf8(&clock).unwrap().parse().unwrap(),
            ));
            let expected = bytes(&rt, &recovered.path().join("expected")).await;
            let point = bytes(&rt, &recovered.path().join("db/cut")).await;
            let point = String::from_utf8_lossy(&point);
            eprintln!("{family} seed {seed}, cut {point}");
            let db = SqliteDb::open_with_clock(&rt, recovered.path(), clock)
                .await
                .unwrap();
            assert_eq!(db.schema_version().await.unwrap(), 2);
            assert_eq!(
                conformance::crash_checkpoint_view(&db).await,
                String::from_utf8(expected).unwrap(),
                "{family} seed {seed}, cut {point}",
            );
        });
    }
}

#[test]
#[ignore = "isolated subprocess for the default SQLite fault VFS"]
fn conformance_child() {
    let Ok(family) = std::env::var("BRAID_VFS_FAMILY") else {
        return;
    };
    let executor = Executor::new().unwrap();
    let fixture = Fixture::new(&executor);
    let rt = &fixture.rt;
    let seed = std::env::var("BRAID_SEED").unwrap().parse().unwrap();
    let destination = std::env::var_os("BRAID_VFS_CUT").map(PathBuf::from);
    let fault = match family.as_str() {
        "sequential" => Fault::WriteError,
        "concurrent" | "lifecycle" | "sessions" => Fault::LoseUnsynced,
        _ => panic!("unknown conformance family {family}"),
    };
    let plan = destination
        .as_deref()
        .map(|destination| CutPlan { destination, fault });
    assert!(
        ROUTE
            .set(Route {
                suffix: Path::new(fixture.directory.path().file_name().unwrap()).join("0/db"),
                device: vfs::Device::default(),
                wal_opens: AtomicUsize::new(0),
            })
            .is_ok()
    );
    executor.block_on(async {
        match family.as_str() {
            "sequential" => {
                conformance::pbt_m0_operations_with_checkpoint(
                    rt,
                    async |clock| fixture.open(clock).await,
                    async |clock| MemDb::new(clock),
                    seed,
                    async |db, model, time| {
                        if let Some(plan) = &plan {
                            let expected = conformance::crash_checkpoint_view(model).await;
                            assert_eq!(conformance::crash_checkpoint_view(db).await, expected);
                            plan.arm(&fixture, time, expected).await;
                        }
                    },
                )
                .await
            }
            "concurrent" => {
                conformance::concurrent_m0_operations_with_checkpoint(
                    rt,
                    async |clock| fixture.open(clock).await,
                    seed,
                    async |db, time| {
                        if let Some(plan) = &plan {
                            // The concurrency runner has checked this boundary
                            // against its serial witness, including both logs.
                            plan.arm(&fixture, time, conformance::crash_checkpoint_view(db).await)
                                .await;
                        }
                    },
                )
                .await
            }
            "lifecycle" | "sessions" => {
                macro_rules! run_lifecycle {
                    ($test:ident) => {{
                        let model = RefCell::new(None);
                        if plan.is_some() {
                            conformance::$test(
                                rt,
                                async |clock| MemDb::new(clock),
                                async |db, _| {
                                    model.replace(Some(
                                        conformance::crash_checkpoint_view(db).await,
                                    ));
                                },
                            )
                            .await;
                        }
                        conformance::$test(
                            rt,
                            async |clock| fixture.open(clock).await,
                            async |db, time| {
                                if let Some(plan) = &plan {
                                    let expected = model.take().unwrap();
                                    assert_eq!(
                                        conformance::crash_checkpoint_view(db).await,
                                        expected
                                    );
                                    plan.arm(&fixture, time, expected).await;
                                }
                            },
                        )
                        .await;
                    }};
                }
                if family == "lifecycle" {
                    run_lifecycle!(credential_lifecycle_with_checkpoint);
                } else {
                    run_lifecycle!(web_session_lifecycle_with_checkpoint);
                }
            }
            _ => unreachable!(),
        }
    });
    assert!(ROUTE.get().unwrap().wal_opens.load(Ordering::Relaxed) > 0);
    assert!(
        plan.is_none(),
        "{family} ran to completion without the expected cut"
    );
}
