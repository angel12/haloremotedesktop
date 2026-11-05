use std::collections::VecDeque;

use russh::client::{self, Msg};
use russh::{ChannelMsg, ChannelReadHalf, ChannelWriteHalf, Disconnect};

use crate::client::ClientHandler;
use crate::SshError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShellEvent {
    /// Terminal output (stdout and stderr together, as a terminal shows them).
    Data(Vec<u8>),
    /// The server closed the shell, e.g. after `exit`.
    Closed { exit_status: Option<u32> },
    /// The connection dropped without the shell closing.
    Lost,
}

pub struct ShellReader {
    read: ChannelReadHalf,
    exit_status: Option<u32>,
    pending: VecDeque<ChannelMsg>,
}

impl ShellReader {
    pub(crate) fn new(read: ChannelReadHalf, pending: VecDeque<ChannelMsg>) -> Self {
        Self {
            read,
            exit_status: None,
            pending,
        }
    }

    /// The next event. Cancel-safe: dropping the future loses nothing.
    pub async fn next(&mut self) -> ShellEvent {
        loop {
            let event = match self.pending.pop_front() {
                Some(event) => Some(event),
                None => self.read.wait().await,
            };
            match event {
                Some(ChannelMsg::Data { data }) => return ShellEvent::Data(data.to_vec()),
                Some(ChannelMsg::ExtendedData { data, .. }) => {
                    return ShellEvent::Data(data.to_vec())
                }
                Some(ChannelMsg::ExitStatus { exit_status }) => {
                    self.exit_status = Some(exit_status)
                }
                Some(ChannelMsg::Close) => {
                    return ShellEvent::Closed {
                        exit_status: self.exit_status,
                    }
                }
                Some(_) => {}
                None if self.exit_status.is_some() => {
                    return ShellEvent::Closed {
                        exit_status: self.exit_status,
                    }
                }
                None => return ShellEvent::Lost,
            }
        }
    }
}

/// Writes to the shell. Owns the connection: dropping it disconnects.
pub struct ShellWriter {
    write: ChannelWriteHalf<Msg>,
    handle: client::Handle<ClientHandler>,
    _transport: crate::client::Transport,
}

impl ShellWriter {
    pub(crate) fn new(
        write: ChannelWriteHalf<Msg>,
        handle: client::Handle<ClientHandler>,
        transport: crate::client::Transport,
    ) -> Self {
        Self {
            write,
            handle,
            _transport: transport,
        }
    }

    pub async fn write(&self, data: &[u8]) -> Result<(), SshError> {
        Ok(self.write.data_bytes(data.to_vec()).await?)
    }

    pub async fn resize(&self, cols: u32, rows: u32) -> Result<(), SshError> {
        Ok(self.write.window_change(cols, rows, 0, 0).await?)
    }

    /// Closes the shell and disconnects politely.
    pub async fn close(&self) {
        let _ = self.write.close().await;
        let _ = self
            .handle
            .disconnect(Disconnect::ByApplication, "", "en")
            .await;
    }
}
