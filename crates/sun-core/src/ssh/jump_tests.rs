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
    async fn channel_open_session(
        &mut self,
        _: Channel<server::Msg>,
        reply: server::ChannelOpenHandle,
        _: &mut server::Session,
    ) -> Result<(), Self::Error> {
        reply.accept().await;
        Ok(())
    }

    async fn shell_request(
        &mut self,
        id: russh::ChannelId,
        session: &mut server::Session,
    ) -> Result<(), Self::Error> {
        session.channel_success(id)?;
        session.data(id, b"ready".to_vec())?;
        if self.0 == "exit" {
            session.exit_status_request(id, 0)?;
            session.eof(id)?;
            session.close(id)?;
        }
        Ok(())
    }

    async fn tcpip_forward(
        &mut self,
        address: &str,
        port: &mut u32,
        _: &mut server::Session,
    ) -> Result<bool, Self::Error> {
        Ok(address == "127.0.0.1" && *port == 23456)
    }
    async fn cancel_tcpip_forward(
        &mut self,
        address: &str,
        port: u32,
        _: &mut server::Session,
    ) -> Result<bool, Self::Error> {
        Ok(address == "127.0.0.1" && port == 23456)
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
        if self.0 == "target" && host == "echo.invalid" {
            reply.accept().await;
            tokio::spawn(async move {
                let (mut reader, mut writer) = tokio::io::split(channel.into_stream());
                let _ = tokio::io::copy(&mut reader, &mut writer).await;
            });
            return Ok(());
        }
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
        forward_agent: false,
        forward_x11: false,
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
            SessionEvent::Connected { handle, routes } => {
                tokio::time::timeout(Duration::from_secs(5), exercise_tunnels(handle, routes))
                    .await
                    .unwrap();
                break;
            }
            SessionEvent::Error(e) => panic!("{e}"),
            _ => panic!("unexpected connection event"),
        }
    }
    assert_eq!(prompts, ["127.0.0.1", "target.invalid"]);
    cmd.send(SessionCommand::Disconnect).unwrap();
    task.await.unwrap();
    std::fs::remove_file(path).unwrap();
}

async fn exercise_tunnels(handle: Arc<ClientHandle>, routes: forward::Routes) {
    use forward::{Mode, Rule, Tunnel};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    async fn wait_for(t: &Tunnel, text: &str) {
        while !t.status().contains(text) {
            assert!(!t.finished(), "{}", t.status());
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
    let rt = tokio::runtime::Handle::current();
    let start = |rule: &Rule| rule.start(&rt, handle.clone(), routes.clone());
    let address = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap();
    let rule = Rule {
        port: address.port(),
        mode: Mode::Local("echo.invalid".into(), 8080),
    };
    let mut t = start(&rule);
    wait_for(&t, "运行中").await;
    wait_for(&start(&rule), "占用").await;
    let mut socket = TcpStream::connect(address).await.unwrap();
    socket.write_all(b"hi").await.unwrap();
    let mut buf = [0; 2];
    socket.read_exact(&mut buf).await.unwrap();
    assert_eq!(buf, *b"hi");
    t.stop();
    wait_for(&t, "已停止").await;
    tokio::net::TcpListener::bind(address).await.unwrap();
    let mut remote = start(&Rule {
        port: 23456,
        mode: Mode::Remote("127.0.0.1".into(), 8080),
    });
    wait_for(&remote, "运行中").await;
    remote.stop();
    wait_for(&remote, "已停止").await;
}

#[tokio::test]
async fn ssh_transport_loss_is_distinct_from_exit_and_manual_close() {
    for action in ["drop", "exit", "manual"] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (socket_tx, socket_rx) = oneshot::channel();
        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let stream = stream.into_std().unwrap();
            socket_tx.send(stream.try_clone().unwrap()).unwrap();
            let session = server::run_stream(
                config(),
                TcpStream::from_std(stream).unwrap(),
                TestServer(action),
            )
            .await
            .unwrap();
            let _ = session.await;
        });
        let path = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let params = SessionParams {
            host: "127.0.0.1".into(),
            port,
            username: action.into(),
            password: Some(action.into()),
            use_agent: false,
            forward_agent: false,
            forward_x11: false,
            jump: None,
            key_path: None,
            passphrase: None,
            rows: 24,
            cols: 80,
            known_hosts: path.clone(),
        };
        let (tx, commands) = mpsc::unbounded_channel();
        let (events, mut rx) = mpsc::unbounded_channel();
        let task = tokio::spawn(run_session(params, commands, events, Arc::new(|| {})));
        let socket = tokio::time::timeout(Duration::from_secs(5), socket_rx)
            .await
            .unwrap()
            .unwrap();
        let mut ready = false;
        loop {
            match tokio::time::timeout(Duration::from_secs(5), rx.recv())
                .await
                .unwrap()
                .unwrap()
            {
                SessionEvent::HostKeyUnknown { reply, .. } => reply.send(true).unwrap(),
                SessionEvent::Connected { .. } => {}
                SessionEvent::Data(data) => {
                    assert_eq!(data, b"ready");
                    ready = true;
                    match action {
                        "drop" => socket.shutdown(std::net::Shutdown::Both).unwrap(),
                        "manual" => tx.send(SessionCommand::Disconnect).unwrap(),
                        _ => {}
                    }
                }
                SessionEvent::Closed { reason } => {
                    assert_ne!(action, "drop", "{reason}");
                    if action == "exit" {
                        assert!(reason.contains("退出码 0"));
                    }
                    break;
                }
                SessionEvent::NetworkError(e) => {
                    assert_eq!(action, "drop", "{e}");
                    break;
                }
                SessionEvent::Error(e) => panic!("{e}"),
                _ => panic!("unexpected event"),
            }
        }
        assert!(ready);
        task.await.unwrap();
        std::fs::remove_file(path).unwrap();
    }
}
