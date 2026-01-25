use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc::Sender,
    Arc, Mutex,
};
use std::thread;
use std::time::Duration;

use arboard::Clipboard;
use sha2::{Digest, Sha256};
use tokio::runtime::Builder;
use tokio::time::{interval, MissedTickBehavior};

use crate::db::Db;
use crate::models::Settings;
use crate::AppEvent;

pub struct ClipboardMonitor {
    db: Db,
    settings: Arc<Mutex<Settings>>,
    sender: Sender<AppEvent>,
    stop: Arc<AtomicBool>,
}

pub struct ClipboardHandle {
    stop: Arc<AtomicBool>,
    join: Option<thread::JoinHandle<()>>,
}

impl Drop for ClipboardHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

impl ClipboardMonitor {
    pub fn new(db: Db, settings: Arc<Mutex<Settings>>, sender: Sender<AppEvent>) -> Self {
        Self {
            db,
            settings,
            sender,
            stop: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn start(self) -> ClipboardHandle {
        let stop = self.stop.clone();
        let stop_thread = stop.clone();
        let join = thread::spawn(move || {
            let runtime = Builder::new_current_thread()
                .enable_time()
                .build()
                .expect("clipboard runtime");

            runtime.block_on(async move {
                let mut clipboard = Clipboard::new().ok();
                let mut last_hash = String::new();
                let mut tick = interval(Duration::from_millis(500));
                tick.set_missed_tick_behavior(MissedTickBehavior::Skip);

                loop {
                    if stop_thread.load(Ordering::Relaxed) {
                        break;
                    }

                    tick.tick().await;

                    if clipboard.is_none() {
                        clipboard = Clipboard::new().ok();
                    }

                    let Some(clipboard) = clipboard.as_mut() else {
                        continue;
                    };

                    let text = match clipboard.get_text() {
                        Ok(text) => text,
                        Err(_) => continue,
                    };

                    if text.trim().is_empty() {
                        continue;
                    }

                    let hash = hash_content(&text);
                    if hash == last_hash {
                        continue;
                    }
                    last_hash = hash.clone();

                    let inserted = match self.db.insert_clip(&text, &hash) {
                        Ok(inserted) => inserted,
                        Err(_) => continue,
                    };

                    if inserted {
                        let max_clips = self
                            .settings
                            .lock()
                            .map(|settings| settings.max_clips)
                            .unwrap_or_else(|_| Settings::default().max_clips);
                        let _ = self.db.trim_unpinned(max_clips);
                        let _ = self.sender.send(AppEvent::NewClip);
                    }
                }
            });
        });

        ClipboardHandle {
            stop,
            join: Some(join),
        }
    }
}

fn hash_content(text: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(text.as_bytes());
    format!("{:x}", hasher.finalize())
}
