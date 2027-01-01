//! SSH X11 转发。远端只收到会话临时令牌，Xauthority 中的凭据只写入本地显示连接。
use super::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use x11rb_protocol::xauth::{get_auth, Family};
const PROTOCOL: &str = "MIT-MAGIC-COOKIE-1";

struct Display {
    socket: Option<PathBuf>,
    number: u16,
    screen: u32,
}

impl Display {
    fn parse(display: &str) -> Result<Self, String> {
        let invalid = "请设置本地 DISPLAY，例如 :0 或 127.0.0.1:0";
        let (host, suffix) = display.rsplit_once(':').ok_or(invalid)?;
        let (number, screen) = suffix.split_once('.').unwrap_or((suffix, "0"));
        let number = number.parse::<u16>().map_err(|_| invalid)?;
        let screen = screen.parse::<u32>().map_err(|_| invalid)?;
        let socket = match host {
            "localhost" | "127.0.0.1" => None,
            "" | "unix" | "unix/" if cfg!(unix) => Some(format!("/tmp/.X11-unix/X{number}").into()),
            "" => None,
            _ if cfg!(unix) && host.starts_with('/') => Some(format!("{host}:{number}").into()),
            _ => return Err(invalid.into()),
        };
        if socket.is_none() && number > u16::MAX - 6000 {
            return Err(invalid.into());
        }
        Ok(Self {
            socket,
            number,
            screen,
        })
    }
    async fn connect(&self) -> std::io::Result<Box<dyn Transport>> {
        #[cfg(unix)]
        if let Some(path) = &self.socket {
            return Ok(Box::new(tokio::net::UnixStream::connect(path).await?));
        }
        Ok(Box::new(
            TcpStream::connect(("127.0.0.1", 6000 + self.number)).await?,
        ))
    }
    fn authority(&self) -> Result<[u8; 16], String> {
        let error = "无法读取本地显示授权，请检查 XAUTHORITY 和 xauth";
        let mut auth = None;
        if self.socket.is_none() {
            auth = get_auth(Family::INTERNET, &[127, 0, 0, 1], self.number).map_err(|_| error)?;
        }
        if auth.is_none() {
            auth = get_auth(
                Family::LOCAL,
                gethostname::gethostname().to_string_lossy().as_bytes(),
                self.number,
            )
            .map_err(|_| error)?;
        }
        let (_, cookie) = auth.ok_or(error)?;
        cookie.try_into().map_err(|_| error.into())
    }
}

pub(super) async fn start(
    channel: &mut russh::Channel<client::Msg>,
    service: &forward::Service,
) -> Result<forward::Lease, String> {
    let display = Arc::new(Display::parse(
        &std::env::var("DISPLAY")
            .map_err(|_| "未设置 DISPLAY，请先启动 X Server（macOS 可使用 XQuartz）")?,
    )?);
    drop(
        tokio::time::timeout(Duration::from_secs(3), display.connect())
            .await
            .map_err(|_| "本地 X Server 无响应")?
            .map_err(|e| format!("无法连接本地 X Server · {e}"))?,
    );
    let real = display.authority()?;
    let token = rand::random::<[u8; 16]>();
    let hex = token.iter().map(|b| format!("{b:02x}")).collect::<String>();
    channel
        .request_x11(true, false, PROTOCOL, hex, display.screen)
        .await
        .map_err(|e| format!("X11 转发请求失败 · {e}"))?;
    forwarding_reply(channel, "X11").await?;
    Ok(service.enable(move |(channel, reply)| {
        let display = display.clone();
        async move {
            reply.accept().await;
            let mut remote = channel.into_stream();
            let mut packet = [0; 48];
            if !matches!(
                tokio::time::timeout(CONNECT_TIMEOUT, remote.read_exact(&mut packet)).await,
                Ok(Ok(_))
            ) {
                return;
            }
            if !authorize(&mut packet, &token, &real) {
                return;
            }
            if let Ok(mut local) = display.connect().await {
                if local.write_all(&packet).await.is_ok() {
                    let _ = tokio::io::copy_bidirectional(&mut remote, &mut local).await;
                }
            }
        }
    }))
}

// 12 字节握手头、18 字节协议名称（补齐到 20 字节）和 16 字节令牌。
fn authorize(packet: &mut [u8; 48], token: &[u8; 16], real: &[u8; 16]) -> bool {
    let read = match packet[0] {
        b'l' => u16::from_le_bytes,
        b'B' => u16::from_be_bytes,
        _ => return false,
    };
    let field = |i: usize| read([packet[i], packet[i + 1]]);
    if field(2) != 11
        || field(6) != 18
        || field(8) != 16
        || &packet[12..30] != PROTOCOL.as_bytes()
        || &packet[32..] != token
    {
        return false;
    }
    packet[32..].copy_from_slice(real);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_display_and_cookie_handshake() {
        assert!(Display::parse("remote:0").is_err());
        assert!(Display::parse("localhost:65535").is_err());
        assert_eq!(Display::parse(":1.2").unwrap().screen, 2);
        for order in *b"lB" {
            let mut packet = [0; 48];
            packet[0] = order;
            let offset = usize::from(order == b'B');
            for (i, v) in [(2, 11), (6, 18), (8, 16)] {
                packet[i + offset] = v;
            }
            packet[12..30].copy_from_slice(PROTOCOL.as_bytes());
            assert!(!authorize(&mut packet, &[1; 16], &[2; 16]));
            assert_eq!(&packet[32..], &[0; 16]);
            packet[32..].fill(1);
            assert!(authorize(&mut packet, &[1; 16], &[2; 16]));
            assert_eq!(&packet[32..], &[2; 16]);
        }
    }
}
