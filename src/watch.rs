//! Meldet, wenn im gezeigten Ordner Dateien dazukommen, verschwinden oder sich aendern.
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

/// So lange muss Ruhe sein, bevor nachgeladen wird. Sonst laedt jede Datei eines Kopiervorgangs die Liste neu.
const QUIET: u32 = 400;
/// Wird ununterbrochen geschrieben, kommt die Meldung trotzdem ab und zu.
const LONGEST: Duration = Duration::from_secs(3);

struct Stop(HANDLE);
unsafe impl Send for Stop {}
unsafe impl Sync for Stop {}

impl Drop for Stop {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// Beobachtet einen Ordner, solange es lebt.
pub struct Watch {
    pub dir: PathBuf,
    stop: Arc<Stop>,
}

impl Watch {
    /// Schickt `msg` mit `id` an das Fenster, sobald sich etwas geaendert hat.
    pub fn new(dir: &Path, hwnd: usize, msg: u32, id: usize) -> Result<Watch> {
        let send = move || unsafe {
            let _ = PostMessageW(Some(HWND(hwnd as _)), msg, WPARAM(id), LPARAM(0));
        };
        Watch::with(dir, send)
    }

    fn with(dir: &Path, send: impl Fn() + Send + 'static) -> Result<Watch> {
        let stop = Arc::new(Stop(unsafe { CreateEventW(None, true, false, None)? }));
        let (s, d) = (stop.clone(), HSTRING::from(crate::long::exact(dir).as_path()));
        std::thread::spawn(move || {
            if let Err(e) = run(&d, &s, send) {
                crate::log(|| format!("Ordner wird nicht beobachtet: {e}"));
            }
        });
        Ok(Watch { dir: dir.into(), stop })
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        unsafe {
            let _ = SetEvent(self.stop.0);
        }
    }
}

fn run(dir: &HSTRING, stop: &Stop, send: impl Fn()) -> Result<()> {
    unsafe {
        let what = FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_SIZE | FILE_NOTIFY_CHANGE_LAST_WRITE;
        let h = FindFirstChangeNotificationW(dir, false, what)?;
        let both = [stop.0, h];
        let changed = WAIT_EVENT(WAIT_OBJECT_0.0 + 1);
        let r = (|| {
            while WaitForMultipleObjects(&both, false, INFINITE) == changed {
                let first = Instant::now();
                FindNextChangeNotification(h)?;
                loop {
                    let w = WaitForMultipleObjects(&both, false, QUIET);
                    if w == changed {
                        FindNextChangeNotification(h)?;
                    }
                    if w == WAIT_OBJECT_0 {
                        return Ok(());
                    }
                    if w != changed || first.elapsed() > LONGEST {
                        break;
                    }
                }
                send();
            }
            Ok(())
        })();
        let _ = FindCloseChangeNotification(h);
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    #[test]
    fn many_files_one_message() {
        let d = std::env::temp_dir().join(format!("flick-watch-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let (tx, rx) = channel();
        let w = Watch::with(&d, move || _ = tx.send(())).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        for i in 0..5 {
            std::fs::write(d.join(format!("{i}.jpg")), "x").unwrap();
        }
        let wait = Duration::from_secs(3);
        assert!(rx.recv_timeout(wait).is_ok());
        assert!(rx.recv_timeout(Duration::from_millis(700)).is_err());
        std::fs::remove_file(d.join("0.jpg")).unwrap();
        assert!(rx.recv_timeout(wait).is_ok());
        // Danach endet der Thread, und mit ihm der Sender.
        drop(w);
        assert_eq!(rx.recv_timeout(wait), Err(std::sync::mpsc::RecvTimeoutError::Disconnected));
        let _ = std::fs::remove_dir_all(&d);
    }
}
