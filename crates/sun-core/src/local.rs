//! 独立的本机伪终端。仅复用终端数据和尺寸事件，不提供 SSH 句柄。
use crate::ssh::{SessionCommand, SessionEvent};
use portable_pty::{native_pty_system, CommandBuilder, PtySize};
use std::{
    io::{Read, Write},
    sync::Arc,
    thread,
    time::Duration,
};
use tokio::sync::mpsc::{error::TryRecvError, UnboundedReceiver, UnboundedSender};

pub fn start(
    commands: UnboundedReceiver<SessionCommand>,
    events: UnboundedSender<SessionEvent>,
    notify: Arc<dyn Fn() + Send + Sync>,
) {
    let mut shell = CommandBuilder::new_default_prog();
    if let Some(home) = dirs::home_dir() {
        shell.cwd(home);
    }
    spawn(shell, commands, events, notify);
}

fn spawn(
    mut shell: CommandBuilder,
    mut commands: UnboundedReceiver<SessionCommand>,
    events: UnboundedSender<SessionEvent>,
    notify: Arc<dyn Fn() + Send + Sync>,
) {
    shell.env("TERM", "xterm-256color");
    thread::spawn(move || {
        let run = || -> anyhow::Result<String> {
            let pair = native_pty_system().openpty(PtySize {
                rows: 24,
                cols: 80,
                ..Default::default()
            })?;
            let mut reader = pair.master.try_clone_reader()?;
            let mut writer = pair.master.take_writer()?;
            let mut child = pair.slave.spawn_command(shell)?;
            drop(pair.slave);
            let _ = events.send(SessionEvent::LocalReady);
            notify();
            let (done, drain) = std::sync::mpsc::channel();
            {
                let events = events.clone();
                let notify = notify.clone();
                thread::spawn(move || {
                    let mut buf = [0; 16384];
                    loop {
                        match reader.read(&mut buf) {
                            Ok(0) => break,
                            Ok(n) => {
                                if events.send(SessionEvent::Data(buf[..n].to_vec())).is_err() {
                                    break;
                                }
                                notify();
                            }
                            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                            Err(_) => break,
                        }
                    }
                    let _ = done.send(());
                });
            }
            let (input, rx) = std::sync::mpsc::channel::<Vec<u8>>();
            thread::spawn(move || {
                while let Ok(bytes) = rx.recv() {
                    if writer
                        .write_all(&bytes)
                        .and_then(|_| writer.flush())
                        .is_err()
                    {
                        break;
                    }
                }
            });
            let result = loop {
                if let Some(status) = child.try_wait()? {
                    drop(input);
                    drop(pair.master);
                    let _ = drain.recv_timeout(Duration::from_millis(350));
                    return Ok(format!("本地终端已退出（退出码 {}）", status.exit_code()));
                }
                match commands.try_recv() {
                    Ok(SessionCommand::Disconnect) | Err(TryRecvError::Disconnected) => {
                        break Ok("本地终端已关闭".into())
                    }
                    Ok(SessionCommand::Resize { rows, cols }) => {
                        if let Err(e) = pair.master.resize(PtySize {
                            rows,
                            cols,
                            ..Default::default()
                        }) {
                            break Err(e);
                        }
                    }
                    Ok(SessionCommand::Input(bytes)) => {
                        if input.send(bytes).is_err() {
                            break Err(anyhow::anyhow!("本地输入已关闭"));
                        }
                    }
                    Err(TryRecvError::Empty) => thread::sleep(Duration::from_millis(15)),
                }
            };
            drop(input);
            let _ = child.kill();
            let _ = child.wait();
            result
        };
        let _ = events.send(match run() {
            Ok(reason) => SessionEvent::Closed { reason },
            Err(e) => SessionEvent::Error(format!("本地终端失败 · {e}")),
        });
        notify();
    });
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    #[tokio::test]
    async fn local_shell_resizes_interacts_and_exits() {
        let (tx, commands) = tokio::sync::mpsc::unbounded_channel();
        let (events, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut shell = CommandBuilder::new("/bin/sh");
        shell.env_remove("ENV");
        shell.env("HISTFILE", "/dev/null");
        spawn(shell, commands, events, Arc::new(|| {}));
        tx.send(SessionCommand::Resize {
            rows: 37,
            cols: 104,
        })
        .unwrap();
        tx.send(SessionCommand::Input(b"stty size; exit 7\n".to_vec()))
            .unwrap();
        let mut bytes = Vec::new();
        loop {
            match tokio::time::timeout(Duration::from_secs(5), rx.recv())
                .await
                .unwrap()
                .unwrap()
            {
                SessionEvent::LocalReady => {}
                SessionEvent::Data(data) => bytes.extend(data),
                SessionEvent::Closed { reason } => {
                    assert!(reason.contains('7'));
                    break;
                }
                SessionEvent::Error(e) => panic!("{e}"),
                _ => panic!("unexpected ssh event"),
            }
        }
        assert!(String::from_utf8_lossy(&bytes).contains("37 104"));
    }
}
