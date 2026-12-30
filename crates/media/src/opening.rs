use std::path::Path;
use std::sync::mpsc::{sync_channel, SyncSender};
use std::sync::{Arc, Mutex, OnceLock};

use crate::{streaming, MediaError, PlaybackSource, Result, StreamShared};

type Job = Box<dyn FnOnce() + Send>;
static OPEN_WORKERS: OnceLock<SyncSender<Job>> = OnceLock::new();

// Two workers let a slow preload and an explicit open progress independently.
// The bounded queue also caps outstanding requests across output recovery.
pub(super) fn submit(job: Job) -> Result<()> {
    let sender = OPEN_WORKERS.get_or_init(|| {
        let (sender, receiver) = sync_channel::<Job>(4);
        let receiver = Arc::new(Mutex::new(receiver));
        for index in 0..2 {
            let receiver = Arc::clone(&receiver);
            let _ = std::thread::Builder::new()
                .name(format!("op-file-open-{index}"))
                .spawn(move || loop {
                    let job = match receiver.lock() {
                        Ok(receiver) => receiver.recv(),
                        Err(_) => break,
                    };
                    match job {
                        Ok(job) => job(),
                        Err(_) => break,
                    }
                });
        }
        sender
    });
    sender.try_send(job).map_err(|_| {
        MediaError::Io(std::io::Error::new(
            std::io::ErrorKind::WouldBlock,
            "audio file opening is busy; try again shortly",
        ))
    })
}

pub(super) fn open(path: &Path) -> Result<(PlaybackSource, Arc<StreamShared>)> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        let metadata = std::fs::symlink_metadata(path).map_err(MediaError::Io)?;
        if requires_download(metadata.file_attributes()) {
            return Err(MediaError::Io(std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                "this audio file is online-only; download it in File Explorer and try again",
            )));
        }
    }
    std::panic::catch_unwind(|| streaming::open_playback(path))
        .unwrap_or_else(|_| Err(MediaError::Decode("audio file open failed".into())))
}

#[cfg(any(windows, test))]
fn requires_download(attributes: u32) -> bool {
    // WinNT.h: RECALL_ON_OPEN overlaps the extended-attributes bit.
    const REPARSE_POINT: u32 = 0x0000_0400;
    const OFFLINE: u32 = 0x0000_1000;
    const RECALL_ON_OPEN: u32 = 0x0004_0000;
    const RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;
    attributes & (OFFLINE | RECALL_ON_DATA_ACCESS) != 0
        || attributes & (REPARSE_POINT | RECALL_ON_OPEN) == (REPARSE_POINT | RECALL_ON_OPEN)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_cloud_only_windows_files_without_mistaking_normal_files() {
        assert!(requires_download(0x0040_0000));
        assert!(requires_download(0x0004_0400));
        assert!(!requires_download(0x0004_0000));
        assert!(requires_download(0x0000_1000));
        assert!(!requires_download(0x20));
        assert!(!requires_download(0x400));
    }

    #[test]
    fn slow_open_job_does_not_block_other_work() {
        let (release, wait) = std::sync::mpsc::channel();
        let (done, completed) = std::sync::mpsc::channel();
        submit(Box::new(move || {
            wait.recv_timeout(std::time::Duration::from_secs(2))
                .unwrap();
            done.send(()).unwrap();
        }))
        .unwrap();
        let (fast, ready) = std::sync::mpsc::channel();
        submit(Box::new(move || {
            fast.send(()).unwrap();
        }))
        .unwrap();
        ready
            .recv_timeout(std::time::Duration::from_secs(1))
            .unwrap();
        assert!(completed.try_recv().is_err());
        release.send(()).unwrap();
        completed
            .recv_timeout(std::time::Duration::from_secs(1))
            .unwrap();
    }
}
