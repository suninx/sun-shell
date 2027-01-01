//! 转发规则只在当前会话中有效。任务退出时同时释放监听器和所有子连接。
use super::*;
use std::{collections::HashMap, io, net::Ipv6Addr, sync::Mutex};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::watch,
    task::JoinSet,
};

const LOCAL: &str = "127.0.0.1";
pub(super) type Incoming = (russh::Channel<client::Msg>, client::ChannelOpenHandle);
type Listeners = HashMap<u32, mpsc::Sender<Incoming>>;

#[derive(Default, Clone)]
pub struct Routes {
    listeners: Arc<Mutex<Listeners>>,
    pub(super) agent: Service,
    pub(super) x11: Service,
}

/// 只有终端会话拿到服务器确认后才注册服务。守卫销毁会终止正在处理的连接。
#[derive(Clone, Default)]
pub(super) struct Service(Arc<Mutex<Option<mpsc::Sender<Incoming>>>>);
pub(super) struct Lease(Service, tokio::task::JoinHandle<()>);
impl Drop for Lease {
    fn drop(&mut self) {
        self.0 .0.lock().unwrap().take();
        self.1.abort();
    }
}
impl Service {
    pub(super) fn incoming(
        &self,
        channel: russh::Channel<client::Msg>,
        reply: client::ChannelOpenHandle,
    ) {
        if let Some(tx) = self.0.lock().unwrap().as_ref() {
            let _ = tx.try_send((channel, reply));
        }
    }
    pub(super) fn enable<F: std::future::Future<Output = ()> + Send + 'static>(
        &self,
        handle: impl Fn(Incoming) -> F + Send + 'static,
    ) -> Lease {
        let (tx, mut rx) = mpsc::channel(16);
        *self.0.lock().unwrap() = Some(tx);
        Lease(
            self.clone(),
            tokio::spawn(async move {
                let mut tasks = JoinSet::new();
                loop {
                    tokio::select! {
                        value=rx.recv(),if tasks.len()<32=>match value{
                            Some(v)=>{tasks.spawn(handle(v));},
                            None=>break,
                        },
                        Some(_)=tasks.join_next()=>{}
                    }
                }
            }),
        )
    }
}

impl Routes {
    pub(super) fn incoming(
        &self,
        channel: russh::Channel<client::Msg>,
        address: &str,
        port: u32,
        reply: client::ChannelOpenHandle,
    ) {
        if address != LOCAL {
            return;
        }
        if let Some(sender) = self.listeners.lock().unwrap().get(&port) {
            let _ = sender.try_send((channel, reply));
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mode {
    Local(String, u16),
    Remote(String, u16),
    Dynamic,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rule {
    pub port: u16,
    pub mode: Mode,
}

pub struct Tunnel {
    stop: Option<oneshot::Sender<()>>,
    status: watch::Receiver<String>,
}

impl Tunnel {
    pub fn status(&self) -> String {
        self.status.borrow().clone()
    }
    pub fn finished(&self) -> bool {
        self.status.has_changed().is_err()
    }
    pub fn stop(&mut self) {
        self.stop.take();
    }
}
impl Rule {
    pub fn start(
        &self,
        rt: &tokio::runtime::Handle,
        ssh: Arc<ClientHandle>,
        routes: Routes,
    ) -> Tunnel {
        let (status, rx) = watch::channel("正在启动".into());
        let (tx, stop) = oneshot::channel();
        let rule = self.clone();
        rt.spawn(async move {
            let result = rule.serve(ssh, routes, stop, &status).await;
            status.send_replace(result.err().unwrap_or_else(|| "已停止".into()));
        });
        Tunnel {
            stop: Some(tx),
            status: rx,
        }
    }

    async fn serve(
        self,
        ssh: Arc<ClientHandle>,
        routes: Routes,
        mut stop: oneshot::Receiver<()>,
        status: &watch::Sender<String>,
    ) -> Result<(), String> {
        if self.port == 0 {
            return Err("监听端口无效".into());
        }
        let mut connections = JoinSet::new();
        if let Mode::Remote(host, target) = self.mode {
            let port = u32::from(self.port);
            let (tx, mut rx) = mpsc::channel(32);
            {
                let mut map = routes.listeners.lock().unwrap();
                if map.contains_key(&port) {
                    return Err("该远程端口已在使用".into());
                }
                map.insert(port, tx);
            }
            let started =
                tokio::time::timeout(CONNECT_TIMEOUT, ssh.tcpip_forward(LOCAL, port)).await;
            if matches!(started, Ok(Ok(_))) {
                status.send_replace("运行中".into());
                loop {
                    tokio::select! {
                        _=&mut stop=>break,
                        Some((channel,reply))=rx.recv(),if connections.len()<128=>{
                            let host=host.clone();
                            connections.spawn(async move{
                                let mut socket=tokio::time::timeout(CONNECT_TIMEOUT,TcpStream::connect((host.as_str(),target))).await??;
                                reply.accept().await;
                                tokio::io::copy_bidirectional(&mut socket,&mut channel.into_stream()).await.map(|_|())
                            });
                        }
                        Some(result)=connections.join_next()=>report(status,result),
                    }
                }
            }
            connections.shutdown().await;
            routes.listeners.lock().unwrap().remove(&port);
            if let Ok(Err(e)) = started {
                return Err(format!(
                    "远程监听失败，端口可能被占用或服务端禁止转发 · {e}"
                ));
            }
            let cancelled =
                tokio::time::timeout(CONNECT_TIMEOUT, ssh.cancel_tcpip_forward(LOCAL, port)).await;
            if !matches!(cancelled, Ok(Ok(()))) {
                return Err("已停止接收，远端未确认释放端口，请断开会话".into());
            }
            return started.map(|_| ()).map_err(|_| "远程监听超时".into());
        }
        let listener = TcpListener::bind((LOCAL, self.port)).await.map_err(|e| {
            if e.kind() == io::ErrorKind::AddrInUse {
                format!("本地端口 {} 已被占用", self.port)
            } else {
                format!("本地监听失败 · {e}")
            }
        })?;
        status.send_replace("运行中".into());
        loop {
            tokio::select! {
                _=&mut stop=>return Ok(()),
                result=listener.accept(),if connections.len()<128=>{
                    let (socket,_)=result.map_err(|e|format!("接收连接失败 · {e}"))?;
                    connections.spawn(outgoing(socket,ssh.clone(),self.mode.clone()));
                }
                Some(result)=connections.join_next()=>report(status,result),
            }
        }
    }
}

fn report(status: &watch::Sender<String>, result: Result<io::Result<()>, tokio::task::JoinError>) {
    if let Ok(Err(e)) = result {
        status.send_replace(format!("运行中 · 上次连接失败 {e}"));
    }
}

async fn outgoing(mut socket: TcpStream, ssh: Arc<ClientHandle>, mode: Mode) -> io::Result<()> {
    let peer = socket.peer_addr()?;
    let dynamic = mode == Mode::Dynamic;
    let (host, port) = match mode {
        Mode::Local(host, port) => (host, port),
        Mode::Dynamic => tokio::time::timeout(CONNECT_TIMEOUT, socks_target(&mut socket)).await??,
        Mode::Remote(..) => unreachable!(),
    };
    let channel = tokio::time::timeout(
        CONNECT_TIMEOUT,
        ssh.channel_open_direct_tcpip(host, port.into(), peer.ip().to_string(), peer.port().into()),
    )
    .await;
    if dynamic {
        let status = if matches!(channel, Ok(Ok(_))) { 0 } else { 5 };
        socket
            .write_all(&[5, status, 0, 1, 0, 0, 0, 0, 0, 0])
            .await?;
    }
    let mut remote = channel?.map_err(io::Error::other)?.into_stream();
    tokio::io::copy_bidirectional(&mut socket, &mut remote).await?;
    Ok(())
}

async fn socks_target(
    socket: &mut (impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin),
) -> io::Result<(String, u16)> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "无效的 SOCKS5 请求");
    if socket.read_u8().await? != 5 {
        return Err(invalid());
    }
    let mut methods = vec![0; socket.read_u8().await? as usize];
    socket.read_exact(&mut methods).await?;
    if !methods.contains(&0) {
        socket.write_all(&[5, 255]).await?;
        return Err(invalid());
    }
    socket.write_all(&[5, 0]).await?;
    let mut header = [0; 4];
    socket.read_exact(&mut header).await?;
    if header[..3] != [5, 1, 0] {
        socket.write_all(&[5, 7, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
        return Err(invalid());
    }
    let host = match header[3] {
        1 => std::net::Ipv4Addr::from(socket.read_u32().await?).to_string(),
        3 => {
            let mut name = vec![0; socket.read_u8().await? as usize];
            socket.read_exact(&mut name).await?;
            String::from_utf8(name).map_err(|_| invalid())?
        }
        4 => Ipv6Addr::from(socket.read_u128().await?).to_string(),
        _ => {
            socket.write_all(&[5, 8, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
            return Err(invalid());
        }
    };
    let port = socket.read_u16().await?;
    if host.is_empty() || host.contains('\0') || port == 0 {
        return Err(invalid());
    }
    Ok((host, port))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn service_is_unavailable_outside_its_session() {
        let routes = Routes::default();
        assert!(routes.agent.0.lock().unwrap().is_none());
        let lease = routes.agent.enable(|_| async {});
        let tx = routes.agent.0.lock().unwrap().clone().unwrap();
        drop(lease);
        assert!(routes.agent.0.lock().unwrap().is_none());
        tokio::time::timeout(Duration::from_secs(1), tx.closed())
            .await
            .unwrap();
    }
    #[tokio::test]
    async fn socks_keeps_remote_dns_and_rejects_udp() {
        let (mut client, mut server) = tokio::io::duplex(256);
        client
            .write_all(&[5, 1, 0, 5, 1, 0, 3, 3, b'w', b'e', b'b', 1, 187])
            .await
            .unwrap();
        assert_eq!(
            socks_target(&mut server).await.unwrap(),
            ("web".into(), 443)
        );
        assert_eq!(client.read_u16().await.unwrap(), 0x0500);
        client.write_all(&[5, 1, 0, 5, 3, 0, 1]).await.unwrap();
        assert!(socks_target(&mut server).await.is_err());
        assert_eq!(client.read_u32().await.unwrap(), 0x05000507);
    }
}
