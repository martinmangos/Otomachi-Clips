use super::*;
use std::sync::Arc;

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap()
}

#[test]
fn the_runs_before_are_kept_and_only_the_oldest_is_lost() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("logs").join("engine.log");
    for run in 1..=12 {
        let mut file = RollingFile::start(&path, MAX_BYTES).unwrap();
        write!(file, "run {run}").unwrap();
    }
    assert_eq!(read(&path), "run 12");
    assert_eq!(read(&numbered(&path, 1)), "run 11");
    assert_eq!(read(&numbered(&path, 9)), "run 3");
    assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), KEPT);
}

#[test]
fn a_long_run_starts_a_new_file_without_splitting_a_line() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("engine.log");
    let mut file = RollingFile::start(&path, 20).unwrap();
    for line in ["first line\n", "second one\n", "third line\n"] {
        file.write_all(line.as_bytes()).unwrap();
    }
    assert_eq!(read(&path), "third line\n");
    assert_eq!(read(&numbered(&path, 1)), "second one\n");
    assert_eq!(read(&numbered(&path, 2)), "first line\n");
    // One write bigger than the limit still goes whole into a file.
    file.write_all(&[b'x'; 50]).unwrap();
    assert_eq!(read(&path).len(), 50);
}

#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl Write for Captured {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_panic_is_written_to_the_log_with_where_it_happened() {
    let captured = Captured::default();
    let writer = captured.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .finish();
    log_panics();
    tracing::subscriber::with_default(subscriber, || {
        let result = std::panic::catch_unwind(|| panic!("made up for the test"));
        assert!(result.is_err());
    });
    let text = String::from_utf8(captured.0.lock().unwrap().clone()).unwrap();
    assert!(text.contains("the engine panicked"), "{text}");
    assert!(text.contains("made up for the test"), "{text}");
    assert!(text.contains("tests.rs"), "{text}");
}
