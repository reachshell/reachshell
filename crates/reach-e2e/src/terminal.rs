//! A host whose person sits at the real terminal front end, with in-memory
//! streams for the keyboard and the screen.

use std::io;
use std::sync::{Arc, Mutex};

use reach_client::{ActiveSession, open};
use reach_host::HostHandle;
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader, DuplexStream};
use tokio::sync::{oneshot, watch};
use tokio::task::JoinHandle;

use crate::rig::{LABEL, Rig, within};

/// The line the front end asks for the code with.
const PROMPT: &str = "Type the six-digit code";

pub struct Terminal {
    pub handle: HostHandle,
    /// Typing goes here; dropping it ends the input.
    pub keyboard: Option<DuplexStream>,
    /// Ctrl-C.
    pub interrupt: Option<oneshot::Sender<()>>,
    front_end: JoinHandle<io::Result<()>>,
    shown: watch::Receiver<()>,
    text: Arc<Mutex<Vec<u8>>>,
    pub dir: TempDir,
}

impl Terminal {
    /// Runs the front end over the rig's host and approves one helper by
    /// typing its code.
    pub async fn session(rig: Rig) -> (Self, ActiveSession) {
        let (keyboard, input) = tokio::io::duplex(64 * 1024);
        let (output, mut screen) = tokio::io::duplex(64 * 1024);
        let (interrupt, interrupted) = oneshot::channel::<()>();
        let stream = rig.tunnel().await;
        let key = rig.key("device_key");
        let helper_logs = rig.helper_logs();
        let invite = rig.invite;
        let front_end = tokio::spawn(reach_term::run(
            rig.handle.clone(),
            rig.events,
            BufReader::new(input),
            output,
            async {
                if interrupted.await.is_err() {
                    std::future::pending::<()>().await;
                }
            },
        ));
        let text: Arc<Mutex<Vec<u8>>> = Arc::default();
        let (show, shown) = watch::channel(());
        let kept = Arc::clone(&text);
        tokio::spawn(async move {
            let mut buffer = [0; 4096];
            while let Ok(read @ 1..) = screen.read(&mut buffer).await {
                kept.lock().unwrap().extend_from_slice(&buffer[..read]);
                show.send_replace(());
            }
        });
        let mut terminal = Self {
            handle: rig.handle,
            keyboard: Some(keyboard),
            interrupt: Some(interrupt),
            front_end,
            shown,
            text,
            dir: rig.dir,
        };
        let pending = within("the sign-in", open(stream, &invite, &key, LABEL))
            .await
            .expect("a pending session");
        terminal.shows(PROMPT).await;
        let line = format!("{}\n", pending.code());
        let keyboard = terminal.keyboard.as_mut().unwrap();
        keyboard.write_all(line.as_bytes()).await.unwrap();
        let session = within("approval", pending.approved(&helper_logs))
            .await
            .expect("an approved session");
        (terminal, session)
    }

    /// Waits until the screen says `wanted`.
    pub async fn shows(&mut self, wanted: &str) {
        let text = Arc::clone(&self.text);
        within(wanted, async {
            while !String::from_utf8_lossy(&text.lock().unwrap()).contains(wanted) {
                self.shown.changed().await.expect("the screen stays open");
            }
        })
        .await;
    }

    /// Everything on the screen so far.
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.text.lock().unwrap()).into_owned()
    }

    /// Waits for the front end to return, with the host closed.
    pub async fn finished(&mut self) -> io::Result<()> {
        let result = within("the front end to return", &mut self.front_end)
            .await
            .unwrap();
        within("the host to close", self.handle.closed()).await;
        result
    }
}
