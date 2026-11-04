//! Signing in on Apple's revision, 003.889, for the probe. The revision's
//! messages and pasteboard codec live in `halo_proto_vnc::apple`.

use std::time::Duration;

pub use halo_proto_vnc::apple::*;
use halo_proto_vnc::auth::{ard_response, ArdChallenge, MAX_ARD_KEY_LEN};
use halo_proto_vnc::messages as m;
use halo_proto_vnc::VncStream;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// The Mac's desktop size and its extended name field.
pub struct ServerInit {
    pub width: u16,
    pub height: u16,
    pub field: NameField,
}

/// Connects, answers as 003.889 and signs in with type 30. No reason comes
/// with a refusal on this revision.
pub async fn sign_in(
    host: &str,
    port: u16,
    user: &str,
    password: &str,
) -> Result<(Box<dyn VncStream>, ServerInit, String), String> {
    let step = Duration::from_secs(15);
    let tcp = tokio::time::timeout(step, TcpStream::connect((host, port)))
        .await
        .map_err(|_| "connect timed out".to_owned())?
        .map_err(|e| format!("connect: {e}"))?;
    let _ = tcp.set_nodelay(true);
    let mut s: Box<dyn VncStream> = Box::new(tcp);
    let io = |e: std::io::Error| format!("sign-in: {e}");

    let mut version = [0u8; 12];
    s.read_exact(&mut version).await.map_err(io)?;
    let banner = String::from_utf8_lossy(&version).trim_end().to_owned();
    if &version[..8] != b"RFB 003." {
        return Err(format!("not RFB: {banner:?}"));
    }
    s.write_all(VERSION).await.map_err(io)?;
    let n = s.read_u8().await.map_err(io)?;
    let mut offered = vec![0u8; usize::from(n)];
    s.read_exact(&mut offered).await.map_err(io)?;
    if !offered.contains(&m::SEC_ARD) {
        return Err(format!(
            "the Mac didn't offer type 30 to 003.889 (offered {offered:?})"
        ));
    }
    s.write_all(&[m::SEC_ARD]).await.map_err(io)?;
    let generator = s.read_u16().await.map_err(io)?;
    let key_len = usize::from(s.read_u16().await.map_err(io)?);
    if key_len == 0 || key_len > MAX_ARD_KEY_LEN {
        return Err(format!("bad type-30 key length {key_len}"));
    }
    let mut prime = vec![0u8; key_len];
    let mut server_pub = vec![0u8; key_len];
    s.read_exact(&mut prime).await.map_err(io)?;
    s.read_exact(&mut server_pub).await.map_err(io)?;
    let ch = ArdChallenge {
        generator,
        key_len,
        prime,
        server_pub,
    };
    let (user, password) = (user.to_owned(), password.to_owned());
    let reply = tokio::task::spawn_blocking(move || ard_response(&ch, &user, &password))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
    s.write_all(&reply).await.map_err(io)?;
    let result = s.read_u32().await.map_err(io)?;
    if result != 0 {
        return Err(format!(
            "the Mac refused the sign-in (result {result}): a wrong password, or the user lacks Screen Sharing access"
        ));
    }

    s.write_all(&[CLIENT_INIT]).await.map_err(io)?;
    let (w, h) = (
        s.read_u16().await.map_err(io)?,
        s.read_u16().await.map_err(io)?,
    );
    let mut pf = [0u8; 16];
    s.read_exact(&mut pf).await.map_err(io)?;
    let len = s.read_u32().await.map_err(io)? as usize;
    if len > 4096 {
        return Err(format!("ServerInit name of {len} bytes"));
    }
    let mut field = vec![0u8; len];
    s.read_exact(&mut field).await.map_err(io)?;
    Ok((
        s,
        ServerInit {
            width: w,
            height: h,
            field: NameField::parse(&field),
        },
        banner,
    ))
}
