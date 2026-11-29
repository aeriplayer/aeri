//! Start-up load of a library of 100,000 tracks (ADR 0038). Run with `cargo bench -p aeri-library`;
//! CI does not run it, because loading a hundred thousand tracks is far too slow under `CodSpeed`'s
//! simulation.

#[path = "../measure/generate.rs"]
mod generate;

use aeri_library::Library;
use divan::Bencher;

fn main() {
    divan::main();
}

#[divan::bench(sample_count = 5, sample_size = 1)]
fn open_100k_tracks(bencher: Bencher) {
    let directory = tempfile::tempdir().expect("the temporary directory is created");
    let path = directory.path().join("library.db");
    generate::generate_database(&path, 100_000).expect("the database is generated");

    bencher.bench_local(|| {
        let library = Library::open(
            &path,
            tokio::sync::mpsc::unbounded_channel::<aeri_library::LibraryEvent>().0,
        )
        .expect("the library opens");
        assert_eq!(library.snapshot().borrow().tracks().len(), 100_000);
        library
    });
}
