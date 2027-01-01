use super::*;
use russh::keys::agent::{client::AgentClient, AgentIdentity};

#[cfg(unix)]
pub(super) async fn socket() -> Result<tokio::net::UnixStream, String> {
    let path = std::env::var_os("SSH_AUTH_SOCK")
        .filter(|p| !p.is_empty())
        .ok_or("未设置 SSH_AUTH_SOCK，请启动本机 SSH Agent")?;
    tokio::net::UnixStream::connect(path)
        .await
        .map_err(|e| format!("本机 SSH Agent 不可用 · {e}"))
}

#[cfg(windows)]
pub(super) async fn socket() -> Result<tokio::net::windows::named_pipe::NamedPipeClient, String> {
    tokio::net::windows::named_pipe::ClientOptions::new()
        .open(r"\\.\pipe\openssh-ssh-agent")
        .map_err(|e| format!("请检查本机 OpenSSH Agent 服务 · {e}"))
}

pub(super) async fn authenticate(handle: &mut ClientHandle, user: String) -> Result<(), String> {
    let mut agent = AgentClient::connect(socket().await?);
    let identities = agent
        .request_identities()
        .await
        .map_err(|e| format!("无法读取 SSH Agent 身份 · {e}"))?;
    if identities.is_empty() {
        return Err("SSH Agent 没有可用身份，请先添加密钥".into());
    }
    for identity in identities {
        let hash = if identity.public_key().algorithm().is_rsa() {
            handle
                .best_supported_rsa_hash()
                .await
                .map_err(|e| format!("协商 RSA 签名算法失败 · {e}"))?
                .flatten()
        } else {
            None
        };
        let result = match identity {
            AgentIdentity::PublicKey { key, .. } => {
                handle
                    .authenticate_publickey_with(&user, key, hash, &mut agent)
                    .await
            }
            AgentIdentity::Certificate { certificate, .. } => {
                handle
                    .authenticate_certificate_with(&user, certificate, hash, &mut agent)
                    .await
            }
        }
        .map_err(|e| format!("SSH Agent 认证失败 · {e}"))?;
        if matches!(result, client::AuthResult::Success) {
            return Ok(());
        }
    }
    Err("SSH Agent 没有被该主机接受的身份，请检查用户名和已加载的公钥".into())
}
