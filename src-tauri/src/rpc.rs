use serde::Deserialize;
use serde_json::{json, Value};
use std::{future::Future, io, time::Duration};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub(crate) const RETRY_MESSAGE: &str =
    "Discord activity is unavailable. Open Discord and try starting again.";
pub(crate) const UNAVAILABLE: &str = "discord_rpc_unavailable";
const ATTEMPT_TIMEOUT: Duration = Duration::from_secs(8);
const RETRY_DELAYS: [Duration; 3] = [
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(4),
];
const HANDSHAKE: u32 = 0;
const FRAME: u32 = 1;
const CLOSE: u32 = 2;
const PING: u32 = 3;
const PONG: u32 = 4;

#[cfg(windows)]
type Stream = tokio::net::windows::named_pipe::NamedPipeClient;
#[cfg(unix)]
type Stream = tokio::net::UnixStream;

#[derive(Deserialize)]
pub(crate) struct ActivityParams {
    pub(crate) app_id: String,
    details: Option<String>,
    state: Option<String>,
    #[serde(rename = "largeImageKey", alias = "large_image_key")]
    large_image_key: Option<String>,
    #[serde(rename = "largeImageText", alias = "large_image_text")]
    large_image_text: Option<String>,
    #[serde(alias = "start_timestamp")]
    timestamp: Option<i64>,
    activity_kind: Option<i32>,
}

impl ActivityParams {
    pub(crate) fn parse(input: &str) -> Result<Self, String> {
        let mut activity: Self = serde_json::from_str(input)
            .map_err(|error| format!("Invalid Discord activity: {error}"))?;
        activity.app_id = activity
            .app_id
            .parse::<u64>()
            .map_err(|_| "Invalid Discord activity application ID")?
            .to_string();
        Ok(activity)
    }

    fn payload(&self) -> Value {
        let kind = self.activity_kind.filter(|kind| matches!(kind, 2 | 3 | 5));
        let mut activity = json!({"type": kind.unwrap_or_default()});
        if let Some(details) = presence_text(self.details.as_deref()) {
            activity["details"] = json!(details);
        }
        if let Some(state) = presence_text(self.state.as_deref()) {
            activity["state"] = json!(state);
        }
        if let Some(timestamp) = self.timestamp {
            activity["timestamps"] = json!({"start": timestamp});
        }
        if let Some(key) = presence_text(self.large_image_key.as_deref()) {
            activity["assets"] = json!({"large_image": key});
            if let Some(text) = presence_text(self.large_image_text.as_deref()) {
                activity["assets"]["large_text"] = json!(text);
            }
        }
        activity
    }
}

fn presence_text(text: Option<&str>) -> Option<&str> {
    text.filter(|text| !text.is_empty())
        .map(|text| &text[..text.floor_char_boundary(128)])
}

pub(crate) struct Client(tokio::task::JoinHandle<()>);

impl Client {
    pub(crate) async fn close(mut self) {
        self.0.abort();
        let _ = (&mut self.0).await;
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub(crate) async fn publish(
    activity: &ActivityParams,
    cancellation: &mut tokio::sync::watch::Receiver<u64>,
    on_disconnect: impl FnOnce() + Send + 'static,
) -> Result<Option<Client>, String> {
    let mut stream = match retry_start(cancellation, || async {
        let mut stream = open_stream().await?;
        publish_activity(&mut stream, activity).await?;
        Ok(stream)
    })
    .await
    {
        Ok(Some(stream)) => stream,
        Ok(None) => return Ok(None),
        Err(error) => {
            eprintln!("Discord RPC: {error}");
            return Err(UNAVAILABLE.into());
        }
    };
    Ok(Some(Client(tokio::spawn(async move {
        // Keep the connection open for the activity. Answer pings until
        // Discord exits or the app drops this client. There is one connection.
        while next_message(&mut stream).await.is_ok() {}
        on_disconnect();
    }))))
}

async fn retry_start<T, F>(
    cancellation: &mut tokio::sync::watch::Receiver<u64>,
    mut attempt: impl FnMut() -> F,
) -> io::Result<Option<T>>
where
    F: Future<Output = io::Result<T>>,
{
    let connect = async {
        let mut delays = RETRY_DELAYS.into_iter();
        loop {
            let error = match tokio::time::timeout(ATTEMPT_TIMEOUT, attempt()).await {
                Ok(Ok(value)) => return Ok(Some(value)),
                Ok(Err(error)) => error,
                Err(_) => io::ErrorKind::TimedOut.into(),
            };
            if matches!(
                error.kind(),
                io::ErrorKind::PermissionDenied | io::ErrorKind::InvalidData
            ) {
                return Err(error);
            }
            let Some(delay) = delays.next() else {
                return Err(error);
            };
            tokio::time::sleep(delay).await;
        }
    };
    tokio::select! {
        biased;
        _ = cancellation.changed() => Ok(None),
        result = connect => result,
    }
}

async fn publish_activity(
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
    activity: &ActivityParams,
) -> io::Result<()> {
    write_frame(
        stream,
        HANDSHAKE,
        &serde_json::to_vec(&json!({
            "v": 1, "client_id": activity.app_id,
        }))?,
    )
    .await?;
    loop {
        let message = next_message(stream).await?;
        if message["evt"] == "READY" && message["cmd"] == "DISPATCH" {
            break;
        }
    }

    let nonce = uuid::Uuid::new_v4().to_string();
    write_frame(
        stream,
        FRAME,
        &serde_json::to_vec(&json!({
            "cmd": "SET_ACTIVITY",
            "nonce": nonce,
            "args": {"pid": std::process::id(), "activity": activity.payload()},
        }))?,
    )
    .await?;
    loop {
        let response = next_message(stream).await?;
        if response["cmd"] == "SET_ACTIVITY" && response["nonce"] == nonce {
            return Ok(());
        }
    }
}

async fn next_message(stream: &mut (impl AsyncRead + AsyncWrite + Unpin)) -> io::Result<Value> {
    loop {
        let opcode = stream.read_u32_le().await?;
        let length = stream.read_u32_le().await? as usize;
        if length > 64 * 1024 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Discord IPC frame exceeded its size limit",
            ));
        }
        let mut bytes = vec![0; length];
        stream.read_exact(&mut bytes).await?;
        match opcode {
            FRAME => {
                let message: Value = serde_json::from_slice(&bytes)?;
                if message["evt"] == "ERROR" {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "Discord rejected the activity request",
                    ));
                }
                return Ok(message);
            }
            CLOSE => return Err(io::Error::other("Discord closed the activity connection")),
            PING => write_frame(stream, PONG, &bytes).await?,
            _ => {}
        }
    }
}

async fn write_frame(
    stream: &mut (impl AsyncWrite + Unpin),
    opcode: u32,
    bytes: &[u8],
) -> io::Result<()> {
    stream.write_u32_le(opcode).await?;
    stream.write_u32_le(bytes.len() as u32).await?;
    stream.write_all(bytes).await
}

#[cfg(windows)]
async fn open_stream() -> io::Result<Stream> {
    for index in 0..10 {
        let name = format!(r"\\.\pipe\discord-ipc-{index}");
        if let Ok(stream) = tokio::net::windows::named_pipe::ClientOptions::new().open(name) {
            return Ok(stream);
        }
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        "Discord IPC pipe is unavailable",
    ))
}

#[cfg(unix)]
async fn open_stream() -> io::Result<Stream> {
    use std::path::PathBuf;

    let mut directories: Vec<PathBuf> = ["XDG_RUNTIME_DIR", "TMPDIR", "TMP", "TEMP"]
        .into_iter()
        .filter_map(std::env::var_os)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .collect();
    directories.push(PathBuf::from("/tmp"));
    for directory in directories {
        for index in 0..10 {
            let name = format!("discord-ipc-{index}");
            for socket in [
                directory.join("app/com.discordapp.Discord").join(&name),
                directory.join(&name),
            ] {
                if let Ok(stream) = Stream::connect(socket).await {
                    return Ok(stream);
                }
            }
        }
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        "Discord IPC socket is unavailable",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn activity_requires_discord_acknowledgment_and_answers_ping() {
        let activity = ActivityParams::parse(
            r#"{"app_id":"123","details":"Playing","large_image_key":"logo","start_timestamp":1234}"#,
        ).unwrap();
        let (mut client, mut desktop) = tokio::io::duplex(4096);
        let fixture = async {
            assert_eq!(desktop.read_u32_le().await.unwrap(), HANDSHAKE);
            let size = desktop.read_u32_le().await.unwrap();
            let mut handshake = vec![0; size as usize];
            desktop.read_exact(&mut handshake).await.unwrap();
            assert_eq!(
                serde_json::from_slice::<Value>(&handshake).unwrap()["client_id"],
                "123"
            );

            write_frame(&mut desktop, PING, b"ping").await.unwrap();
            assert_eq!(desktop.read_u32_le().await.unwrap(), PONG);
            assert_eq!(desktop.read_u32_le().await.unwrap(), 4);
            let mut pong = [0; 4];
            desktop.read_exact(&mut pong).await.unwrap();
            assert_eq!(&pong, b"ping");

            write_frame(&mut desktop, FRAME, br#"{"cmd":"DISPATCH","evt":"READY"}"#)
                .await
                .unwrap();
            let request = next_message(&mut desktop).await.unwrap();
            assert_eq!(request["cmd"], "SET_ACTIVITY");
            assert_eq!(request["args"]["activity"]["assets"]["large_image"], "logo");
            assert_eq!(request["args"]["activity"]["timestamps"]["start"], 1234);
            write_frame(
                &mut desktop,
                FRAME,
                &serde_json::to_vec(&json!({
                    "cmd": "SET_ACTIVITY", "nonce": request["nonce"],
                }))
                .unwrap(),
            )
            .await
            .unwrap();
        };
        let (result, ()) = tokio::time::timeout(Duration::from_secs(2), async {
            tokio::join!(publish_activity(&mut client, &activity), fixture)
        })
        .await
        .unwrap();
        result.unwrap();
    }

    #[tokio::test]
    async fn a_closed_connection_ends_the_attempt() {
        let activity = ActivityParams::parse(r#"{"app_id":"123"}"#).unwrap();
        let (mut client, desktop) = tokio::io::duplex(4096);
        drop(desktop);
        let result = publish_activity(&mut client, &activity).await;
        assert!(result.is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn transient_start_failures_get_three_retries_with_exponential_backoff() {
        use tokio::time::Instant;
        for succeeds_on_fourth in [false, true] {
            let (_keep_open, mut cancellation) = tokio::sync::watch::channel(0);
            let start = Instant::now();
            let mut attempts = Vec::new();
            let started = retry_start(&mut cancellation, || {
                attempts.push(start.elapsed().as_secs());
                std::future::ready(if succeeds_on_fourth && attempts.len() == 4 {
                    Ok(())
                } else {
                    Err(io::ErrorKind::NotFound.into())
                })
            })
            .await;
            assert_eq!(attempts, [0, 1, 3, 7]);
            if succeeds_on_fourth {
                assert_eq!(started.unwrap(), Some(()));
            } else {
                assert_eq!(started.unwrap_err().kind(), io::ErrorKind::NotFound);
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn cancelling_during_backoff_prevents_another_attempt() {
        let (cancel, mut cancellation) = tokio::sync::watch::channel(0);
        let mut attempts = 0;
        let stop = async {
            tokio::time::sleep(Duration::from_millis(500)).await;
            cancel.send(1).unwrap();
        };
        let (result, ()) = tokio::join!(
            retry_start(&mut cancellation, || {
                attempts += 1;
                std::future::ready(Err::<(), _>(io::ErrorKind::NotFound.into()))
            }),
            stop
        );
        assert_eq!(result.unwrap(), None);
        assert_eq!(attempts, 1);
    }
}
