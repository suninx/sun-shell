//! 无 PTY 的独立 SSH exec 通道。每条输出流有固定上限，仍会继续读取到通道关闭。
use crate::ssh::ClientHandle;
use russh::{client, ChannelMsg, Sig};
use serde_json::{json, Value};
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::oneshot;

const LIMIT: usize = 128 * 1024;
#[derive(Default)]
struct Output {
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    truncated: bool,
    status: Option<&'static str>,
    error: Option<String>,
    exit_code: Option<u32>,
    duration_ms: u64,
}
impl Output {
    fn append(&mut self, err: bool, bytes: &[u8]) {
        let buf = if err {
            &mut self.stderr
        } else {
            &mut self.stdout
        };
        let n = bytes.len().min(LIMIT - buf.len());
        buf.extend_from_slice(&bytes[..n]);
        self.truncated |= n < bytes.len();
    }
}

pub struct Job {
    started: Instant,
    data: Arc<Mutex<Output>>,
    cancel: Option<oneshot::Sender<()>>,
}

impl Job {
    /// 在调用方提供的 runtime 上执行，不占用 UI 线程。
    pub fn start(
        rt: &tokio::runtime::Handle,
        handle: Arc<ClientHandle>,
        command: String,
        timeout: Duration,
        notify: impl Fn() + Send + 'static,
    ) -> Self {
        Self::spawn(rt, handle, command, timeout, notify)
    }
    fn spawn<H: client::Handler + 'static>(
        rt: &tokio::runtime::Handle,
        handle: Arc<client::Handle<H>>,
        command: String,
        timeout: Duration,
        notify: impl Fn() + Send + 'static,
    ) -> Self {
        let started = Instant::now();
        let (tx, rx) = oneshot::channel();
        let data = Arc::new(Mutex::new(Output::default()));
        let out = data.clone();
        rt.spawn(async move {
            let (status, code, error) = execute(&handle, command, timeout, rx, &out).await;
            {
                let mut o = out.lock().unwrap();
                o.duration_ms = started.elapsed().as_millis() as u64;
                o.status = Some(status);
                o.exit_code = code;
                o.error = error;
            }
            notify();
        });
        Self {
            started,
            data,
            cancel: Some(tx),
        }
    }
    pub fn running(&self) -> bool {
        self.data.lock().unwrap().status.is_none()
    }
    pub fn cancel(&mut self) {
        if let Some(tx) = self.cancel.take() {
            let _ = tx.send(());
        }
    }
    pub fn snapshot(&self) -> Value {
        let d = self.data.lock().unwrap();
        json!({"status":d.status.unwrap_or(if self.cancel.is_some(){"running"}else{"cancelling"}),
              "exit_code":d.exit_code,"error":d.error,"truncated":d.truncated,
              "stdout":String::from_utf8_lossy(&d.stdout),"stderr":String::from_utf8_lossy(&d.stderr),
              "duration_ms":if d.status.is_some(){d.duration_ms}else{self.started.elapsed().as_millis() as u64}})
    }
}

type Outcome = (&'static str, Option<u32>, Option<String>);
async fn execute<H: client::Handler>(
    handle: &client::Handle<H>,
    command: String,
    timeout: Duration,
    mut cancel: oneshot::Receiver<()>,
    out: &Mutex<Output>,
) -> Outcome {
    let deadline = tokio::time::sleep(timeout);
    tokio::pin!(deadline);
    let mut channel = tokio::select! {
        biased;
        _=&mut cancel=>return ("cancelled",None,None),
        _=&mut deadline=>return ("timed_out",None,None),
        result=handle.channel_open_session()=>match result{Ok(c)=>c,Err(e)=>return ("failed",None,Some(e.to_string()))}
    };
    let run = async {
        channel
            .exec(true, command)
            .await
            .map_err(|e| e.to_string())?;
        channel.eof().await.map_err(|e| e.to_string())?;
        let mut code = None;
        while let Some(msg) = channel.wait().await {
            match msg {
                ChannelMsg::Data { data } => out.lock().unwrap().append(false, &data),
                ChannelMsg::ExtendedData { data, .. } => out.lock().unwrap().append(true, &data),
                ChannelMsg::ExitStatus { exit_status } => code = Some(exit_status),
                ChannelMsg::ExitSignal { signal_name, .. } => {
                    return Err(format!("进程因信号 {signal_name:?} 退出"))
                }
                ChannelMsg::Failure => return Err("服务器拒绝执行命令".to_string()),
                ChannelMsg::Close => break,
                _ => {}
            }
        }
        code.ok_or_else(|| "通道关闭，未收到退出码".to_string())
    };
    let result = tokio::select! {
        biased;
        _=&mut cancel=>("cancelled",None,None),
        _=&mut deadline=>("timed_out",None,None),
        result=run=>match result{Ok(code)=>("exited",Some(code),None),Err(e)=>("failed",None,Some(e))}
    };
    let _ = tokio::time::timeout(Duration::from_millis(500), async {
        if matches!(result.0, "cancelled" | "timed_out") {
            let _ = channel.signal(Sig::TERM).await;
        }
        let _ = channel.close().await;
    })
    .await;
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use russh::{keys, server, Channel, ChannelId};
    struct Peer;
    impl client::Handler for Peer {
        type Error = russh::Error;
        async fn check_server_key(
            &mut self,
            _: &keys::PublicKeyOrCertificate,
        ) -> Result<bool, Self::Error> {
            Ok(true)
        }
    }
    impl server::Handler for Peer {
        type Error = russh::Error;
        async fn auth_none(&mut self, _: &str) -> Result<server::Auth, Self::Error> {
            Ok(server::Auth::Accept)
        }
        async fn channel_open_session(
            &mut self,
            _: Channel<server::Msg>,
            reply: server::ChannelOpenHandle,
            _: &mut server::Session,
        ) -> Result<(), Self::Error> {
            reply.accept().await;
            Ok(())
        }
        async fn exec_request(
            &mut self,
            id: ChannelId,
            data: &[u8],
            s: &mut server::Session,
        ) -> Result<(), Self::Error> {
            s.channel_success(id)?;
            if data == b"demo" {
                s.data(id, "out")?;
                s.extended_data(id, 1, "err")?;
                s.exit_status_request(id, 7)?;
                s.eof(id)?;
                s.close(id)?;
            }
            Ok(())
        }
    }
    #[tokio::test]
    async fn isolated_ssh_channels_exit_cancel_and_timeout() {
        let (a, b) = tokio::io::duplex(65536);
        let mut config = server::Config::default();
        config
            .keys
            .push(keys::PrivateKey::random(&mut rand::rng(), keys::Algorithm::Ed25519).unwrap());
        tokio::spawn(async move {
            let _ = server::run_stream(Arc::new(config), a, Peer)
                .await
                .unwrap()
                .await;
        });
        let mut handle = client::connect_stream(Default::default(), b, Peer)
            .await
            .unwrap();
        assert!(handle.authenticate_none("demo").await.unwrap().success());
        let handle = Arc::new(handle);
        let start = |cmd: &str, ms| {
            Job::spawn(
                &tokio::runtime::Handle::current(),
                handle.clone(),
                cmd.into(),
                Duration::from_millis(ms),
                || {},
            )
        };
        let job = start("demo", 2000);
        let timeout = start("slow", 100);
        let mut cancelled = start("slow", 2000);
        cancelled.cancel();
        tokio::time::timeout(Duration::from_secs(4), async {
            while job.running() || timeout.running() || cancelled.running() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let v = job.snapshot();
        assert_eq!(v["exit_code"], 7, "{v}");
        assert_eq!(v["stdout"], "out");
        assert_eq!(v["stderr"], "err");
        assert_eq!(timeout.snapshot()["status"], "timed_out");
        assert_eq!(cancelled.snapshot()["status"], "cancelled");
    }
    #[test]
    fn output_has_a_per_stream_limit() {
        let mut out = Output::default();
        out.append(false, &vec![b'a'; LIMIT + 1]);
        out.append(true, b"error");
        assert!(out.truncated);
        assert_eq!(out.stdout.len(), LIMIT);
        assert_eq!(out.stderr, b"error");
    }
}
