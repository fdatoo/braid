//! Models loss of unsynced filesystem operations at the migration boundary.
//! SQLite writes real database, journal and WAL bytes; this does not simulate
//! faults inside SQLite's VFS (BRA-35).

use super::*;
use futures_util::{AsyncWriteExt, StreamExt, stream};
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

const DB: &str = "db";
const SNAPSHOT: &str = "db/.upgrade";
const MARKER: &str = "db/.upgrade/pending";
const PARENTS: [&str; 3] = ["", DB, SNAPSHOT];
static BOOTSTRAP_REGISTRY: &[Migration] = &[
    REGISTRY[0],
    Migration {
        version: 2,
        name: "test migration after fresh bootstrap",
        apply: |tx| {
            tx.execute_batch("CREATE TABLE stream.bootstrapped (id INTEGER PRIMARY KEY)")
                .map_err(storage)
        },
    },
];

#[derive(Clone, Default, PartialEq, Eq, Hash)]
struct Image {
    directories: BTreeSet<PathBuf>,
    files: BTreeMap<PathBuf, Arc<[u8]>>,
}

impl Image {
    fn capture(root: &Path) -> Self {
        use rt_tokio::read_regular_file;

        let directories = [DB, SNAPSHOT]
            .into_iter()
            .filter_map(|dir| match read_regular_file(&root.join(dir), 0) {
                Err(error) if error.kind() == io::ErrorKind::InvalidData => Some(dir.into()),
                Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                result => panic!("unexpected directory probe for {dir}: {result:?}"),
            })
            .collect();
        let mut files = BTreeMap::new();
        let mut read = |name: PathBuf| match read_regular_file(&root.join(&name), 1024 * 1024) {
            Ok(bytes) => {
                files.insert(name, bytes.into());
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => panic!("inspect {}: {error}", name.display()),
        };
        read(MARKER.into());
        for schema in FILES {
            for path in [
                db_path(Path::new(DB), schema),
                db_path(Path::new(SNAPSHOT), schema),
                db_path(Path::new(SNAPSHOT), schema).with_extension("restore"),
            ] {
                for suffix in ["-wal", "-shm", "-journal"] {
                    read(sidecar(&path, suffix));
                }
                read(path);
            }
        }
        Self { directories, files }
    }

    fn has_dir(&self, path: &Path) -> bool {
        path == Path::new("") || self.directories.contains(path)
    }

    fn copy_entries(&mut self, parent: &Path, from: &Self) {
        self.directories
            .retain(|path| path.parent() != Some(parent));
        self.directories.extend(
            from.directories
                .iter()
                .filter(|path| path.parent() == Some(parent))
                .cloned(),
        );
        self.files.retain(|path, _| path.parent() != Some(parent));
        self.files.extend(
            from.files
                .iter()
                .filter(|(path, _)| path.parent() == Some(parent))
                .map(|(path, contents)| (path.clone(), Arc::clone(contents))),
        );
    }

    fn drop_unreachable(&mut self) {
        if !self.has_dir(Path::new(DB)) {
            self.directories.remove(Path::new(SNAPSHOT));
        }
        let directories = &self.directories;
        self.files.retain(|path, _| {
            path.parent()
                .is_some_and(|parent| directories.contains(parent))
        });
    }

    async fn materialize(&self, rt: &TokioRuntime, root: &Path) {
        for dir in &self.directories {
            rt.create_dir_all(&root.join(dir)).await.unwrap();
        }
        for (path, bytes) in &self.files {
            let mut file = rt.create_file(&root.join(path)).await.unwrap();
            file.write_all(bytes).await.unwrap();
            file.flush().await.unwrap();
        }
    }
}

struct Model {
    root: PathBuf,
    durable: Image,
    synced_data: BTreeMap<PathBuf, Arc<[u8]>>,
    edges: Vec<String>,
    seen: HashSet<Image>,
    cases: Vec<(String, Image)>,
}

impl Model {
    fn at(root: &Path) -> Self {
        let durable = Image::capture(root);
        Self {
            root: root.to_owned(),
            synced_data: durable.files.clone(),
            durable,
            edges: Vec::new(),
            seen: HashSet::new(),
            cases: Vec::new(),
        }
    }

    fn observe(&mut self, stage: Stage<'_>) {
        let relative = |path: &Path| path.strip_prefix(&self.root).unwrap().to_owned();
        let visible = Image::capture(&self.root);
        match stage {
            Stage::Filesystem(FsEdge::DirectoryCreated(_)) => {}
            Stage::Filesystem(FsEdge::FileCreated(path)) => {
                if relative(path) == Path::new(MARKER) {
                    for schema in FILES {
                        let snapshot = db_path(Path::new(SNAPSHOT), schema);
                        assert_eq!(
                            self.durable.files.get(&snapshot),
                            Some(&visible.files[&snapshot])
                        );
                    }
                }
                self.synced_data.remove(&relative(path));
            }
            Stage::Filesystem(FsEdge::Removed(path)) => {
                let path = relative(path);
                if FILES
                    .iter()
                    .any(|schema| db_path(Path::new(SNAPSHOT), schema) == path)
                {
                    assert!(!self.durable.files.contains_key(Path::new(MARKER)));
                }
                self.synced_data.remove(&path);
            }
            Stage::Filesystem(FsEdge::FileSynced(path)) => {
                let path = relative(path);
                self.synced_data
                    .insert(path.clone(), visible.files[&path].clone());
            }
            Stage::Filesystem(FsEdge::Renamed { from, to }) => {
                assert!(self.durable.files.contains_key(Path::new(MARKER)));
                let bytes = self.synced_data.remove(&relative(from)).unwrap();
                self.synced_data.insert(relative(to), bytes);
            }
            Stage::Filesystem(FsEdge::DirectorySynced(path)) => {
                self.durable
                    .copy_entries(&relative(path), &self.with_synced_contents(&visible));
            }
            Stage::DatabasesOpened | Stage::Applied(_) | Stage::Committed(_) | Stage::Verified => {
                assert!(self.durable.files.contains_key(Path::new(MARKER)));
                // Treat live SQLite I/O as opaque here. By contrast the
                // migration owns publication of copied and restored files.
                let db = Path::new(DB);
                self.durable
                    .files
                    .retain(|path, _| path.parent() != Some(db));
                self.synced_data.retain(|path, _| path.parent() != Some(db));
                for (path, bytes) in &visible.files {
                    if path.parent() == Some(db) {
                        self.durable.files.insert(path.clone(), bytes.clone());
                        self.synced_data.insert(path.clone(), bytes.clone());
                    }
                }
            }
            _ => {}
        }
        let edge = format!("{stage:?}").replace(self.root.to_str().unwrap(), "");
        self.edges.push(edge.clone());
        self.case(
            format!("{edge}: all visible writes survive"),
            visible.clone(),
        );
        let synced_contents = self.with_synced_contents(&visible);
        // Directory entries can survive independently on the two sides of a
        // cross-directory rename. A surviving file name is not a file sync.
        for mask in 0..1 << PARENTS.len() {
            let mut image = self.durable.clone();
            for (bit, parent) in PARENTS.iter().enumerate() {
                if mask & (1 << bit) != 0 {
                    image.copy_entries(Path::new(parent), &synced_contents);
                }
            }
            image.drop_unreachable();
            self.case(
                format!("{edge}: surviving unsynced directories {mask:03b}"),
                image,
            );
        }
    }

    fn with_synced_contents(&self, visible: &Image) -> Image {
        let mut image = visible.clone();
        for (path, bytes) in &mut image.files {
            *bytes = self.synced_data.get(path).cloned().unwrap_or_default();
        }
        image
    }

    fn case(&mut self, label: String, image: Image) {
        if self.seen.insert(image.clone()) {
            self.cases.push((label, image));
        }
    }
}

#[test]
fn up_1_filesystem_cuts_recover_both_registries() {
    let (executor, rt, _) = fixture();
    executor.block_on(async {
        for scenario in ["bootstrap", "upgrade", "rearm", "recovery", "recovery-resumed"] {
            let dir = tempfile::tempdir().unwrap();
            if scenario != "bootstrap" {
                start(&rt, dir.path(), SCHEMA_ONE).await.unwrap();
                seed(&dir.path().join(DB));
            }
            if scenario.starts_with("recovery") {
                let committed = CRASH_BOUNDARIES.iter().position(|s| *s == Stage::Committed(2)).unwrap();
                run_child(dir.path(), "crash", committed, 91);
                if scenario == "recovery-resumed" {
                    run_child(dir.path(), "crash-recovery", 0, 91);
                }
            }

            let model = Arc::new(Mutex::new(Model::at(dir.path())));
            let tapped = Arc::clone(&model);
            let registry = if scenario == "bootstrap" || scenario.starts_with("recovery") {
                SCHEMA_ONE
            } else {
                TEST_REGISTRY
            };
            let marker_unlinked = AtomicBool::new(false);
            let result = prepare(&rt, dir.path(), rt.now(), registry, move |stage| {
                tapped.lock().unwrap().observe(stage);
                // Fail after unlink and before its directory sync. Recovery
                // must re-arm the marker before the first live rename.
                if scenario == "rearm"
                    && matches!(stage, Stage::Filesystem(FsEdge::Removed(path)) if path.ends_with(MARKER))
                    && !marker_unlinked.swap(true, Ordering::Relaxed)
                {
                    return Err(problem("injected marker publication failure"));
                }
                Ok(())
            })
            .await;
            if scenario == "rearm" {
                let error = causes(&result.unwrap_err());
                assert!(error.contains("previous schema restored"), "{error}");
            } else {
                result.unwrap();
            }
            let model = Arc::into_inner(model).unwrap().into_inner().unwrap();
            match scenario {
                "bootstrap" | "upgrade" => {
                    assert!(model.edges.iter().any(|e| e.contains("DirectoryCreated")));
                    assert!(model.edges.iter().any(|e| e.contains("FileSynced") && e.contains(MARKER)));
                    assert!(!model.edges.iter().any(|e| e.contains("Renamed")));
                }
                "rearm" => {
                    assert_eq!(model.edges.iter().filter(|e| e.contains("FileCreated") && e.contains(MARKER)).count(), 2);
                }
                "recovery" => {
                    for suffix in ["-wal", "-shm"] {
                        assert!(model.edges.iter().any(|e| e.contains("Removed")
                            && e.contains(&format!("/db/meta.db{suffix}"))));
                    }
                }
                "recovery-resumed" => {
                    assert!(model.edges.iter().any(|e| e.contains("Removed") && e.contains("stream.restore")));
                }
                _ => unreachable!(),
            }
            assert!(model.cases.len() >= 8, "{scenario}: no crash coverage");
            println!("{scenario}: {} edges, {} distinct images", model.edges.len(), model.cases.len());
            let rt = &rt;
            stream::iter(model.cases)
                .for_each_concurrent(4, |(cut, image)| async move {
                    let cut = format!("{scenario}: {cut}");
                    if scenario == "bootstrap" {
                        replay_bootstrap(rt, &image, &cut).await;
                    } else {
                        replay_both(rt, &image, &cut).await;
                    }
                })
                .await;
        }
    });
}

async fn replay_bootstrap(rt: &TokioRuntime, image: &Image, cut: &str) {
    for registry in [SCHEMA_ONE, BOOTSTRAP_REGISTRY] {
        let dir = tempfile::tempdir().unwrap();
        image.materialize(rt, dir.path()).await;
        start(rt, dir.path(), registry)
            .await
            .unwrap_or_else(|error| panic!("{cut}: {}", causes(&error)));
        let conn = Connection::open(dir.path().join("db/meta.db")).unwrap();
        assert_eq!(schema_version(&conn).unwrap(), head(registry), "{cut}");
        assert!(!crate::accounts::is_claimed(&conn).unwrap(), "{cut}");
        if std::ptr::eq(registry, BOOTSTRAP_REGISTRY) {
            let stream = Connection::open(dir.path().join("db/stream.db")).unwrap();
            stream
                .execute("INSERT INTO bootstrapped VALUES (1)", [])
                .unwrap();
        }
    }
}

async fn replay_both(rt: &TokioRuntime, image: &Image, cut: &str) {
    let old = tempfile::tempdir().unwrap();
    image.materialize(rt, old.path()).await;
    let old_version = match start(rt, old.path(), SCHEMA_ONE).await {
        Ok(()) => 1,
        Err(error) => {
            let error = causes(&error);
            assert!(
                !image.files.contains_key(Path::new(MARKER)) && error.contains("newer"),
                "{cut}: {error}"
            );
            3
        }
    };
    assert_contents(&old.path().join(DB), old_version);

    let new = tempfile::tempdir().unwrap();
    image.materialize(rt, new.path()).await;
    start(rt, new.path(), TEST_REGISTRY)
        .await
        .unwrap_or_else(|error| panic!("{cut}: {}", causes(&error)));
    assert_contents(&new.path().join(DB), 3);
}
