//! 回环 SSH 跳板机。目标主机直接在通道内运行，不依赖外部网络或用户凭据。
use super::*;
use russh::{
    keys::{Algorithm, PrivateKey},
    server, Channel,
};

struct TestServer(&'static str);

fn config() -> Arc<server::Config> {
    let mut cfg = server::Config::default();
    cfg.keys
        .push(PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519).unwrap());
    cfg.auth_rejection_time = Duration::ZERO;
    Arc::new(cfg)
}

impl server::Handler for TestServer {
    type Error = russh::Error;
    async fn auth_password(
        &mut self,
        user: &str,
        password: &str,
    ) -> Result<server::Auth, Self::Error> {
        assert_eq!(user, self.0);
        assert_eq!(password, self.0);
        Ok(server::Auth::Accept)
    }
    async fn channel_open_direct_tcpip(
        &mut self,
        channel: Channel<server::Msg>,
        host: &str,
        port: u32,
        _: &str,
        _: u32,
        reply: server::ChannelOpenHandle,
        _: &mut server::Session,
    ) -> Result<(), Self::Error> {
        assert_eq!((host, port), ("target.invalid", 22));
        reply.accept().await;
        tokio::spawn(async move {
            let session = server::run_stream(config(), channel.into_stream(), TestServer("target"))
                .await
                .unwrap();
            let _ = session.await;
        });
        Ok(())
    }
}

#[tokio::test]
async fn prompt_for_each_host_and_authenticate_independently() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let session = server::run_stream(config(), stream, TestServer("jump"))
            .await
            .unwrap();
        let _ = session.await;
    });
    let path = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    let mut params = SessionParams {
        host: "127.0.0.1".into(),
        port,
        username: "jump".into(),
        password: Some("jump".into()),
        use_agent: false,
        jump: None,
        key_path: None,
        passphrase: None,
        cols: 80,
        rows: 24,
        known_hosts: path.clone(),
    };
    params = SessionParams {
        host: "target.invalid".into(),
        port: 22,
        username: "target".into(),
        password: Some("target".into()),
        jump: Some(Box::new(params.clone())),
        ..params
    };
    let (cmd, commands) = mpsc::unbounded_channel();
    let (events, mut rx) = mpsc::unbounded_channel();
    let task = tokio::spawn(run_sftp_session(params, commands, events, Arc::new(|| {})));
    let mut prompts = Vec::new();
    loop {
        match tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
            .unwrap()
        {
            SessionEvent::HostKeyUnknown { host, reply, .. } => {
                prompts.push(host);
                reply.send(true).unwrap();
            }
            SessionEvent::Connected { .. } => break,
            SessionEvent::Error(e) => panic!("{e}"),
            _ => panic!("unexpected connection event"),
        }
    }
    assert_eq!(prompts, ["127.0.0.1", "target.invalid"]);
    cmd.send(SessionCommand::Disconnect).unwrap();
    task.await.unwrap();
    std::fs::remove_file(path).unwrap();
}
