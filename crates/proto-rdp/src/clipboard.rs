//! The clipboard channel's backend: it only reports what happened; the
//! session thread acts on it (spec §6, "Clipboard").

use halo_bounded_queue::Sender;

use ironrdp_cliprdr::backend::CliprdrBackend;
use ironrdp_cliprdr::pdu::{
    ClipboardFormat, ClipboardFormatId, ClipboardGeneralCapabilityFlags, FileContentsRequest,
    FileContentsResponse, FormatDataRequest, FormatDataResponse, LockDataId,
};

/// Clipboard text from the server over this many bytes is dropped.
pub const MAX_CLIPBOARD_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ClipEvent {
    /// The server is ready (Monitor Ready): the client must answer with its
    /// capabilities and format list before either side can copy.
    FormatListRequested,
    /// The server copied something that includes Unicode text.
    RemoteHasText,
    /// The server wants the text the client announced.
    TextRequested,
    /// The text the client asked for, if it was usable.
    Text(String),
}

#[derive(Debug)]
pub(crate) struct ClipBackend {
    pub(crate) events: Sender<ClipEvent>,
}

ironrdp_core::impl_as_any!(ClipBackend);

/// Decodes CF_UNICODETEXT (UTF-16LE, NUL-terminated), refusing text over
/// [`MAX_CLIPBOARD_BYTES`] once decoded.
pub(crate) fn decode_text(response: &FormatDataResponse<'_>) -> Option<String> {
    if response.is_error() || response.data().len() > MAX_CLIPBOARD_BYTES * 2 {
        return None;
    }
    let text = response.to_unicode_string().ok()?;
    (text.len() <= MAX_CLIPBOARD_BYTES).then_some(text)
}

impl CliprdrBackend for ClipBackend {
    fn temporary_directory(&self) -> &str {
        ""
    }

    fn client_capabilities(&self) -> ClipboardGeneralCapabilityFlags {
        ClipboardGeneralCapabilityFlags::empty()
    }

    fn on_ready(&mut self) {}

    fn on_request_format_list(&mut self) {
        let _ = self.events.send(ClipEvent::FormatListRequested);
    }

    fn on_process_negotiated_capabilities(&mut self, _: ClipboardGeneralCapabilityFlags) {}

    fn on_remote_copy(&mut self, available_formats: &[ClipboardFormat]) {
        if available_formats
            .iter()
            .any(|f| f.id == ClipboardFormatId::CF_UNICODETEXT)
        {
            let _ = self.events.send(ClipEvent::RemoteHasText);
        }
    }

    fn on_format_data_request(&mut self, request: FormatDataRequest) {
        if request.format == ClipboardFormatId::CF_UNICODETEXT {
            let _ = self.events.send(ClipEvent::TextRequested);
        }
    }

    fn on_format_data_response(&mut self, response: FormatDataResponse<'_>) {
        if let Some(text) = decode_text(&response) {
            let _ = self.events.send(ClipEvent::Text(text));
        }
    }

    fn on_file_contents_request(&mut self, _: FileContentsRequest) {}

    fn on_file_contents_response(&mut self, _: FileContentsResponse<'_>) {}

    fn on_lock(&mut self, _: LockDataId) {}

    fn on_unlock(&mut self, _: LockDataId) {}
}

impl ClipEvent {
    pub(crate) fn cost(&self) -> usize {
        match self {
            Self::Text(text) => text.capacity(),
            _ => 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ironrdp_cliprdr::pdu::OwnedFormatDataResponse;

    #[test]
    fn monitor_ready_asks_the_session_for_a_format_list() {
        let (tx, mut rx) = halo_bounded_queue::channel(ClipEvent::cost);
        let mut backend = ClipBackend { events: tx };
        backend.on_request_format_list();
        assert_eq!(rx.try_recv(), Ok(ClipEvent::FormatListRequested));
    }

    #[test]
    fn unicode_text_decodes_and_errors_do_not() {
        let ok = OwnedFormatDataResponse::new_unicode_string("héllo 😀");
        assert_eq!(decode_text(&ok), Some("héllo 😀".into()));
        assert_eq!(decode_text(&OwnedFormatDataResponse::new_error()), None);
    }

    #[test]
    fn huge_text_is_dropped() {
        let big = "x".repeat(MAX_CLIPBOARD_BYTES + 1);
        assert_eq!(
            decode_text(&OwnedFormatDataResponse::new_unicode_string(&big)),
            None
        );
    }
}
