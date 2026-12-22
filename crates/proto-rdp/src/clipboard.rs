//! CLIPRDR offers multiple representations of one copy. Responses have no
//! format ID, so keep one outstanding request, even across clipboard changes.
use halo_bounded_queue::Sender;
use ironrdp_cliprdr::{backend::CliprdrBackend, pdu::*, Client, CliprdrClient, CliprdrSvcMessages};

pub const MAX_CLIPBOARD_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_TRANSFER: usize = 7 * 1024 * 1024;
const MAX_TEXT: usize = 1024 * 1024;
const CHUNK: usize = 256 * 1024;
const HTML: ClipboardFormatId = ClipboardFormatId(0xc001);
const RTF: ClipboardFormatId = ClipboardFormatId(0xc002);
const PNG: ClipboardFormatId = ClipboardFormatId(0xc003);

#[derive(Clone, PartialEq, Eq)]
pub enum ClipboardPart {
    Text { text: String },
    Html { data: Vec<u8> },
    Rtf { data: Vec<u8> },
    Png { data: Vec<u8> },
    Dib { data: Vec<u8> },
    DibV5 { data: Vec<u8> },
    File { name: String, data: Vec<u8> },
}

impl std::fmt::Debug for ClipboardPart {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ClipboardPart({} bytes)", self.cost())
    }
}

pub fn cost(parts: &[ClipboardPart]) -> usize {
    std::mem::size_of_val(parts) + parts.iter().map(ClipboardPart::cost).sum::<usize>()
}

pub fn valid_offer(parts: &[ClipboardPart]) -> bool {
    let files = matches!(parts.first(), Some(ClipboardPart::File { .. }));
    !parts.is_empty()
        && parts.len() <= 64
        && parts.iter().map(ClipboardPart::len).sum::<usize>() <= MAX_TRANSFER
        && cost(parts) <= MAX_CLIPBOARD_BYTES
        && parts.iter().all(|p| match p {
            ClipboardPart::File { name, .. } => files && safe_name(name),
            ClipboardPart::Text { text } => !files && text.len() <= MAX_TEXT,
            _ => !files,
        })
}

fn safe_name(name: &str) -> bool {
    !name.is_empty()
        && !name.ends_with(['.', ' '])
        && name.encode_utf16().count() <= 259
        && !name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
        && !name.chars().any(char::is_control)
        && !ironrdp_cliprdr::is_windows_device_name(name)
}

impl ClipboardPart {
    fn len(&self) -> usize {
        match self {
            Self::Text { text } => text.len(),
            Self::File { name, data } => name.len() + data.len(),
            Self::Html { data }
            | Self::Rtf { data }
            | Self::Png { data }
            | Self::Dib { data }
            | Self::DibV5 { data } => data.len(),
        }
    }
    fn cost(&self) -> usize {
        match self {
            Self::Text { text } => text.capacity(),
            Self::File { name, data } => name.capacity() + data.capacity(),
            Self::Html { data }
            | Self::Rtf { data }
            | Self::Png { data }
            | Self::Dib { data }
            | Self::DibV5 { data } => data.capacity(),
        }
    }
    fn format(&self) -> Option<ClipboardFormat> {
        Some(match self {
            Self::Text { .. } => ClipboardFormat::new(ClipboardFormatId::CF_UNICODETEXT),
            Self::Html { .. } => ClipboardFormat::new(HTML).with_name(ClipboardFormatName::HTML),
            Self::Rtf { .. } => ClipboardFormat::new(RTF)
                .with_name(ClipboardFormatName::new_static("Rich Text Format")),
            Self::Png { .. } => {
                ClipboardFormat::new(PNG).with_name(ClipboardFormatName::new_static("PNG"))
            }
            Self::Dib { .. } => ClipboardFormat::new(ClipboardFormatId::CF_DIB),
            Self::DibV5 { .. } => ClipboardFormat::new(ClipboardFormatId::CF_DIBV5),
            Self::File { .. } => return None,
        })
    }
    // ImageIO encodes BGRA as a V5 header followed by pixels. Older
    // Windows consumers ask for CF_DIB. Keep the RGB masks and pixels
    // and omit the V5-only color space and profile fields on demand.
    fn legacy_bitmap(&self) -> Option<&[u8]> {
        let Self::DibV5 { data } = self else {
            return None;
        };
        (data.len() > 124
            && data[..4] == 124u32.to_le_bytes()
            && data[14..16] == 32u16.to_le_bytes()
            && data[16..20] == 3u32.to_le_bytes()
            && data[112..120] == [0; 8])
            .then_some(data)
    }

    fn response(&self) -> OwnedFormatDataResponse {
        match self {
            Self::Text { text } => OwnedFormatDataResponse::new_unicode_string(text),
            Self::Html { data }
            | Self::Rtf { data }
            | Self::Png { data }
            | Self::Dib { data }
            | Self::DibV5 { data } => OwnedFormatDataResponse::new_data(data.clone()),
            Self::File { .. } => OwnedFormatDataResponse::new_error(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Text,
    Html,
    Rtf,
    Png,
    Dib,
    DibV5,
    Files,
}
impl Kind {
    fn from_format(f: &ClipboardFormat) -> Option<Self> {
        match f.id {
            ClipboardFormatId::CF_UNICODETEXT => Some(Self::Text),
            ClipboardFormatId::CF_DIB => Some(Self::Dib),
            ClipboardFormatId::CF_DIBV5 => Some(Self::DibV5),
            _ => match f.name()?.value() {
                "HTML Format" => Some(Self::Html),
                "Rich Text Format" => Some(Self::Rtf),
                "PNG" | "image/png" => Some(Self::Png),
                "FileGroupDescriptorW" => Some(Self::Files),
                _ => None,
            },
        }
    }
    fn decode(self, data: Vec<u8>) -> Option<ClipboardPart> {
        Some(match self {
            Self::Text => ClipboardPart::Text {
                text: decode_text(&OwnedFormatDataResponse::new_data(data))?,
            },
            Self::Html => ClipboardPart::Html { data },
            Self::Rtf => ClipboardPart::Rtf { data },
            Self::Png => ClipboardPart::Png { data },
            Self::Dib => ClipboardPart::Dib { data },
            Self::DibV5 => ClipboardPart::DibV5 { data },
            Self::Files => return None,
        })
    }
}

// Verify framing and chunk checksums before skipping the Windows bitmap
// fallback. Clipboard storage may have padding after the final PNG chunk.
fn complete_png(data: &[u8]) -> bool {
    let Some(mut rest) = data.strip_prefix(b"\x89PNG\r\n\x1a\n") else {
        return false;
    };
    if !rest.starts_with(b"\0\0\0\rIHDR") {
        return false;
    }
    let mut pixels = false;
    while rest.len() >= 12 {
        let len = u32::from_be_bytes([rest[0], rest[1], rest[2], rest[3]]) as usize;
        if len > rest.len() - 12 {
            return false;
        }
        let chunk = &rest[4..8 + len];
        if crc32fast::hash(chunk).to_be_bytes() != rest[8 + len..12 + len] {
            return false;
        }
        match &chunk[..4] {
            b"IDAT" if len > 0 => pixels = true,
            b"IEND" => return pixels && len == 0,
            _ => {}
        }
        rest = &rest[12 + len..];
    }
    false
}

fn decode_text(response: &FormatDataResponse<'_>) -> Option<String> {
    if response.is_error() || response.data().len() > MAX_TEXT * 2 + 2 {
        return None;
    }
    let text = response.to_unicode_string().ok()?;
    (text.len() <= MAX_TEXT).then_some(text)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ClipEvent {
    FormatListRequested,
    FileSupport(bool),
    Ready,
    Remote(Vec<(Kind, ClipboardFormatId)>),
    Request(ClipboardFormatId),
    Data(Option<Vec<u8>>),
    Files(Vec<FileDescriptor>),
    Read(FileContentsRequest),
    Lock(u32),
    Unlock(u32),
    Chunk(u32, Option<Vec<u8>>),
}
impl ClipEvent {
    pub(crate) fn cost(&self) -> usize {
        match self {
            Self::Data(Some(bytes)) | Self::Chunk(_, Some(bytes)) => bytes.capacity(),
            Self::Files(files) => files.len() * 1024,
            _ => 0,
        }
    }
}
#[derive(Debug)]
pub(crate) struct ClipBackend {
    pub(crate) events: Sender<ClipEvent>,
}
ironrdp_core::impl_as_any!(ClipBackend);
impl CliprdrBackend for ClipBackend {
    fn temporary_directory(&self) -> &str {
        ""
    }
    fn client_capabilities(&self) -> ClipboardGeneralCapabilityFlags {
        ClipboardGeneralCapabilityFlags::USE_LONG_FORMAT_NAMES
            | ClipboardGeneralCapabilityFlags::CAN_LOCK_CLIPDATA
            | ClipboardGeneralCapabilityFlags::STREAM_FILECLIP_ENABLED
            | ClipboardGeneralCapabilityFlags::FILECLIP_NO_FILE_PATHS
    }
    fn on_ready(&mut self) {
        let _ = self.events.send(ClipEvent::Ready);
    }
    fn on_request_format_list(&mut self) {
        let _ = self.events.send(ClipEvent::FormatListRequested);
    }
    fn on_process_negotiated_capabilities(&mut self, flags: ClipboardGeneralCapabilityFlags) {
        let _ = self.events.send(ClipEvent::FileSupport(
            flags.contains(ClipboardGeneralCapabilityFlags::STREAM_FILECLIP_ENABLED),
        ));
    }
    fn on_remote_copy(&mut self, formats: &[ClipboardFormat]) {
        let mut requests = Vec::new();
        // Pop in reverse order. Prefer PNG, fall back to Windows bitmaps.
        for kind in [
            Kind::Dib,
            Kind::DibV5,
            Kind::Png,
            Kind::Rtf,
            Kind::Html,
            Kind::Text,
            Kind::Files,
        ] {
            if let Some(f) = formats.iter().find(|f| Kind::from_format(f) == Some(kind)) {
                requests.push((kind, f.id));
            }
        }
        let _ = self.events.send(ClipEvent::Remote(requests));
    }
    fn on_format_data_request(&mut self, r: FormatDataRequest) {
        let _ = self.events.send(ClipEvent::Request(r.format));
    }
    fn on_format_data_response(&mut self, r: FormatDataResponse<'_>) {
        let data =
            (!r.is_error() && r.data().len() <= MAX_CLIPBOARD_BYTES).then(|| r.data().to_vec());
        let _ = self.events.send(ClipEvent::Data(data));
    }
    fn on_remote_file_list(&mut self, files: &[FileDescriptor], _: Option<u32>) {
        let _ = self.events.send(ClipEvent::Files(if files.len() <= 64 {
            files.to_vec()
        } else {
            vec![]
        }));
    }
    fn on_file_contents_request(&mut self, r: FileContentsRequest) {
        let _ = self.events.send(ClipEvent::Read(r));
    }
    fn on_file_contents_response(&mut self, r: FileContentsResponse<'_>) {
        let data = (!r.is_error() && r.data().len() <= CHUNK).then(|| r.data().to_vec());
        let _ = self.events.send(ClipEvent::Chunk(r.stream_id(), data));
    }
    fn on_lock(&mut self, id: LockDataId) {
        let _ = self.events.send(ClipEvent::Lock(id.0));
    }
    fn on_unlock(&mut self, id: LockDataId) {
        let _ = self.events.send(ClipEvent::Unlock(id.0));
    }
}

type Messages = CliprdrSvcMessages<Client>;

#[derive(Default)]
struct LockedFiles {
    ids: std::collections::HashSet<u32>,
    parts: Vec<ClipboardPart>,
}

#[derive(Default)]
pub(crate) struct Clipboard {
    local: Vec<ClipboardPart>,
    echo_text: Option<String>,
    locks: std::collections::HashSet<u32>,
    // IronRDP also unlocks idle snapshots. Allow retries of the current
    // offer only, never a lookup by index in a replacement offer.
    idle: std::collections::VecDeque<u32>,
    previous: std::collections::VecDeque<LockedFiles>,
    next_offset: std::collections::HashMap<i32, u64>,
    ready: bool,
    file_support: bool,
    announced: bool,
    pending: Vec<(Kind, ClipboardFormatId)>,
    waiting: Option<Kind>,
    requested_at: Option<tokio::time::Instant>,
    stale: bool,
    received: Vec<ClipboardPart>,
    files: Vec<FileDescriptor>,
    stream: u32,
}
impl Clipboard {
    pub(crate) fn files_enabled(&self) -> bool {
        self.ready && self.file_support
    }

    /// Publish available representations if an optional response stalls.
    /// Only reconnect if an untagged response blocks a newer copy for 30s.
    pub(crate) fn recovery_deadline(&self) -> Option<tokio::time::Instant> {
        let delay = if self.stale && !self.pending.is_empty() {
            30
        } else if !self.stale && self.waiting.is_some() && !self.received.is_empty() {
            5
        } else {
            return None;
        };
        self.requested_at
            .map(|at| at + std::time::Duration::from_secs(delay))
    }

    pub(crate) fn timed_out(&mut self) -> Option<Vec<ClipboardPart>> {
        if self.stale {
            return None;
        }
        let parts = std::mem::take(&mut self.received);
        self.cancel();
        Some(parts)
    }

    fn cancel(&mut self) {
        self.idle.clear();
        if !self.locks.is_empty() {
            // Keep at most two superseded file offers (each <= 7 MiB).
            // Move the bytes once, regardless of how many locks share them.
            if self.previous.len() == 2 {
                self.previous.pop_front();
            }
            self.previous.push_back(LockedFiles {
                ids: std::mem::take(&mut self.locks),
                parts: std::mem::take(&mut self.local),
            });
        }
        self.next_offset.clear();
        self.pending.clear();
        self.stale = self.waiting.is_some();
        self.received.clear();
        self.files.clear();
    }
    pub(crate) fn offer(
        &mut self,
        client: &mut CliprdrClient,
        parts: Vec<ClipboardPart>,
    ) -> Option<Messages> {
        if !valid_offer(&parts)
            || (matches!(parts.first(), Some(ClipboardPart::File { .. })) && !self.files_enabled())
        {
            return None;
        }
        self.cancel();
        self.echo_text = None;
        self.local = parts;
        self.announced = false;
        if self.ready {
            self.announce(client)
        } else {
            None
        }
    }
    fn announce(&self, client: &mut CliprdrClient) -> Option<Messages> {
        if matches!(self.local.first(), Some(ClipboardPart::File { .. })) && client.is_ready() {
            let files = self
                .local
                .iter()
                .filter_map(|p| match p {
                    ClipboardPart::File { name, data } => {
                        Some(FileDescriptor::new(name.clone()).with_file_size(data.len() as u64))
                    }
                    _ => None,
                })
                .collect();
            return client.initiate_file_copy(files).ok();
        }
        let mut formats: Vec<_> = self
            .local
            .iter()
            .filter_map(ClipboardPart::format)
            .collect();
        if self.local.iter().any(|p| p.legacy_bitmap().is_some())
            && !formats.iter().any(|f| f.id == ClipboardFormatId::CF_DIB)
        {
            formats.push(ClipboardFormat::new(ClipboardFormatId::CF_DIB));
        }
        client.initiate_copy(&formats).ok()
    }

    fn requested_format(&self, id: ClipboardFormatId) -> OwnedFormatDataResponse {
        if let Some(part) = self
            .local
            .iter()
            .find(|p| p.format().is_some_and(|f| f.id == id))
        {
            return part.response();
        }
        if id == ClipboardFormatId::CF_DIB {
            if let Some(v5) = self.local.iter().find_map(ClipboardPart::legacy_bitmap) {
                let mut dib = Vec::with_capacity(v5.len() - 72);
                dib.extend(40u32.to_le_bytes());
                dib.extend_from_slice(&v5[4..52]);
                dib.extend_from_slice(&v5[124..]);
                return OwnedFormatDataResponse::new_data(dib);
            }
        }
        OwnedFormatDataResponse::new_error()
    }
    fn read(&mut self, r: FileContentsRequest) -> FileContentsResponse<'static> {
        let parts = match r.data_id {
            Some(id) if self.locks.contains(&id) || self.idle.contains(&id) => &self.local,
            Some(id) => {
                let Some(files) = self.previous.iter().find(|f| f.ids.contains(&id)) else {
                    return FileContentsResponse::new_error(r.stream_id);
                };
                &files.parts
            }
            None if r.position > 0 && self.next_offset.get(&r.index) != Some(&r.position) => {
                return FileContentsResponse::new_error(r.stream_id);
            }
            None => &self.local,
        };
        if let Some(ClipboardPart::File { data, .. }) = parts.get(r.index as usize) {
            if r.flags == FileContentsFlags::SIZE {
                return FileContentsResponse::new_size_response(r.stream_id, data.len() as u64);
            }
            if r.flags == FileContentsFlags::RANGE {
                if let Some(tail) = data.get(r.position as usize..) {
                    let len = tail.len().min(r.requested_size as usize);
                    if r.data_id.is_none() {
                        self.next_offset.insert(r.index, r.position + len as u64);
                    }
                    return FileContentsResponse::new_data_response(
                        r.stream_id,
                        tail[..len].to_vec(),
                    );
                }
            }
        }
        FileContentsResponse::new_error(r.stream_id)
    }
    fn start_files(&mut self, files: Vec<FileDescriptor>) -> bool {
        let mut remaining = MAX_TRANSFER;
        if files.is_empty()
            || !files.iter().all(|f| {
                let size = f.file_size.unwrap_or(0);
                if size > remaining as u64
                    || f.relative_path.is_some()
                    || !safe_name(&f.name)
                    || f.attributes
                        .is_some_and(|a| a.contains(ClipboardFileAttributes::DIRECTORY))
                {
                    return false;
                }
                remaining -= size as usize;
                true
            })
        {
            return false;
        }
        self.files = files;
        true
    }
    fn next_chunk(&mut self, client: &mut CliprdrClient) -> Option<Messages> {
        // Resolve missing lengths before allocating any file payloads.
        if let Some(index) = self.files.iter().position(|file| file.file_size.is_none()) {
            self.stream = self.stream.wrapping_add(1);
            return client
                .request_file_contents(FileContentsRequest {
                    stream_id: self.stream,
                    index: index as i32,
                    flags: FileContentsFlags::SIZE,
                    position: 0,
                    requested_size: 8,
                    data_id: None,
                })
                .ok();
        }
        self.pending.clear();
        for (index, file) in self.files.iter().enumerate() {
            let size = file.file_size? as usize;
            if self.received.len() == index {
                self.received.push(ClipboardPart::File {
                    name: file.name.clone(),
                    data: Vec::with_capacity(size),
                });
            }
            let ClipboardPart::File { data, .. } = &self.received[index] else {
                return None;
            };
            if data.len() == size {
                continue;
            }
            self.stream = self.stream.wrapping_add(1);
            return client
                .request_file_contents(FileContentsRequest {
                    stream_id: self.stream,
                    index: index as i32,
                    flags: FileContentsFlags::RANGE,
                    position: data.len() as u64,
                    requested_size: (size - data.len()).min(CHUNK) as u32,
                    data_id: None,
                })
                .ok();
        }
        self.files.clear();
        None
    }
    pub(crate) fn handle(
        &mut self,
        client: &mut CliprdrClient,
        event: ClipEvent,
    ) -> Option<Messages> {
        match event {
            ClipEvent::FormatListRequested => {
                // File lists must wait until the initial format list is acknowledged.
                self.announced = !matches!(self.local.first(), Some(ClipboardPart::File { .. }));
                return self.announce(client);
            }
            ClipEvent::FileSupport(enabled) => {
                self.file_support = enabled;
                return None;
            }
            ClipEvent::Ready => {
                self.ready = true;
                if !self.announced && !self.local.is_empty() {
                    return self.announce(client);
                }
                return None;
            }
            ClipEvent::Request(id) => {
                let response = self.requested_format(id);
                return client.submit_format_data(response).ok();
            }
            ClipEvent::Lock(id) | ClipEvent::Unlock(id) => {
                for files in &mut self.previous {
                    files.ids.remove(&id);
                }
                self.previous.retain(|files| !files.ids.is_empty());
                if matches!(event, ClipEvent::Lock(_)) {
                    self.idle.retain(|&old| old != id);
                    if self.locks.len() < 100
                        && matches!(self.local.first(), Some(ClipboardPart::File { .. }))
                    {
                        self.locks.insert(id);
                    }
                } else if self.locks.remove(&id) {
                    if self.idle.len() == 100 {
                        self.idle.pop_front();
                    }
                    self.idle.push_back(id);
                }
                return None;
            }
            ClipEvent::Read(r) => return client.submit_file_contents(self.read(r)).ok(),
            ClipEvent::Remote(requests) => {
                if self.waiting.is_some() && (!self.stale || self.pending.is_empty()) {
                    self.requested_at = Some(tokio::time::Instant::now());
                }
                self.cancel();
                // Match before downstream queues can coalesce the format list
                // and response, or the UI can send a different local copy.
                if !self.local.is_empty() {
                    self.echo_text = self.local.drain(..).find_map(|part| match part {
                        ClipboardPart::Text { text } => Some(text),
                        _ => None,
                    });
                }
                self.pending = requests;
            }
            ClipEvent::Data(data) => {
                let kind = self.waiting.take()?;
                if !self.stale {
                    if let Some(part) = data.and_then(|d| kind.decode(d)) {
                        // Reserve queue space for cursor and window updates.
                        if cost(&self.received) + part.cost() <= MAX_TRANSFER {
                            if let ClipboardPart::Png { data } = &part {
                                // Avoid downloading two uncompressed bitmaps for a
                                // complete PNG. Keep fallback formats for broken framing.
                                if complete_png(data) {
                                    self.pending.clear();
                                } else {
                                    return self.request_next(client);
                                }
                            }
                            self.received.push(part);
                        }
                    }
                }
            }
            ClipEvent::Files(files) => {
                if self.waiting.take() == Some(Kind::Files)
                    && !self.stale
                    && self.start_files(files)
                {
                    return self.next_chunk(client);
                }
            }
            ClipEvent::Chunk(id, chunk) => {
                if id != self.stream || self.files.is_empty() {
                    return None;
                }
                if let Some(file) = self.files.iter_mut().find(|file| file.file_size.is_none()) {
                    file.file_size = chunk
                        .and_then(|data| data.try_into().ok())
                        .map(u64::from_le_bytes);
                    let valid = file.file_size.is_some();
                    let files = std::mem::take(&mut self.files);
                    if valid && self.start_files(files) {
                        return self.next_chunk(client);
                    }
                    // The list was unusable. Try a non-file representation.
                    return self.request_next(client);
                }
                let size = self
                    .files
                    .get(self.received.len().checked_sub(1)?)?
                    .file_size? as usize;
                let Some(ClipboardPart::File { data, .. }) = self.received.last_mut() else {
                    return None;
                };
                let Some(chunk) = chunk.filter(|c| !c.is_empty() && c.len() <= size - data.len())
                else {
                    self.cancel();
                    return None;
                };
                data.extend(chunk);
                return self.next_chunk(client);
            }
        }
        self.request_next(client)
    }

    fn request_next(&mut self, client: &mut CliprdrClient) -> Option<Messages> {
        if self.waiting.is_some() {
            return None;
        }
        self.stale = false;
        let (kind, id) = self.pending.pop()?;
        let messages = client.initiate_paste(id).ok()?;
        self.waiting = Some(kind);
        self.requested_at = Some(tokio::time::Instant::now());
        Some(messages)
    }
    pub(crate) fn is_echo(&mut self, parts: &[ClipboardPart]) -> bool {
        if matches!(parts, [ClipboardPart::Text { text }] if self.echo_text.as_ref() == Some(text))
        {
            return true;
        }
        self.echo_text = None;
        false
    }
    pub(crate) fn take(&mut self) -> Option<Vec<ClipboardPart>> {
        (self.waiting.is_none()
            && self.files.is_empty()
            && self.pending.is_empty()
            && !self.received.is_empty())
        .then(|| std::mem::take(&mut self.received))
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
        let big = "x".repeat(MAX_TEXT + 1);
        assert_eq!(
            decode_text(&OwnedFormatDataResponse::new_unicode_string(&big)),
            None
        );
    }

    struct Peer {
        client: CliprdrClient,
        clipboard: Clipboard,
        rx: halo_bounded_queue::Receiver<ClipEvent>,
    }

    impl Peer {
        fn new() -> Self {
            Self::negotiated(true)
        }
        fn negotiated(files: bool) -> Self {
            let (events, rx) = halo_bounded_queue::channel(ClipEvent::cost);
            let backend = ClipBackend { events };
            let mut flags = backend.client_capabilities();
            flags.set(
                ClipboardGeneralCapabilityFlags::STREAM_FILECLIP_ENABLED,
                files,
            );
            let mut peer = Self {
                client: CliprdrClient::new(Box::new(backend)),
                clipboard: Clipboard::default(),
                rx,
            };
            peer.receive(ClipboardPdu::Capabilities(Capabilities::new(
                ClipboardProtocolVersion::V2,
                flags,
            )));
            peer.receive(ClipboardPdu::MonitorReady);
            peer.receive(ClipboardPdu::FormatListResponse(FormatListResponse::Ok));
            assert!(peer.client.is_ready());
            peer
        }

        fn receive(&mut self, pdu: ClipboardPdu<'_>) {
            use ironrdp_svc::SvcProcessor;
            self.client
                .process(&ironrdp_core::encode_vec(&pdu).unwrap())
                .unwrap();
            while let Ok(event) = self.rx.try_recv() {
                self.clipboard.handle(&mut self.client, event);
            }
        }

        fn formats(&mut self, formats: &[ClipboardFormat]) {
            self.receive(ClipboardPdu::FormatList(
                FormatList::new_unicode(formats, true).unwrap(),
            ));
        }
    }

    #[test]
    fn file_support_requires_negotiation() {
        let mut peer = Peer::negotiated(false);
        assert!(!peer.clipboard.files_enabled());
        assert!(peer
            .clipboard
            .offer(
                &mut peer.client,
                vec![ClipboardPart::File {
                    name: "x".into(),
                    data: vec![1]
                }]
            )
            .is_none());
        assert!(peer.clipboard.local.is_empty());
        assert!(Peer::new().clipboard.files_enabled());
    }

    #[test]
    fn remote_formats_are_matched_by_name_and_published_together() {
        let mut peer = Peer::new();
        peer.formats(&[
            ClipboardFormat::new(ClipboardFormatId(0xc123)).with_name(ClipboardFormatName::HTML),
            ClipboardFormat::new(ClipboardFormatId(0xc124))
                .with_name(ClipboardFormatName::new_static("Rich Text Format")),
            ClipboardFormat::new(ClipboardFormatId::CF_UNICODETEXT),
            ClipboardFormat::new(ClipboardFormatId::CF_DIB),
            ClipboardFormat::new(ClipboardFormatId::CF_DIBV5),
            ClipboardFormat::new(ClipboardFormatId(0xc125))
                .with_name(ClipboardFormatName::new_static("PNG")),
        ]);
        let expected = vec![
            ClipboardPart::Text {
                text: "hello".into(),
            },
            ClipboardPart::Html { data: vec![1] },
            ClipboardPart::Rtf { data: vec![2] },
            ClipboardPart::Png {
                data: vec![
                    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0,
                    0, 1, 8, 2, 0, 0, 0, 144, 119, 83, 222, 0, 0, 0, 12, 73, 68, 65, 84, 120, 156,
                    99, 248, 207, 192, 0, 0, 3, 1, 1, 0, 201, 254, 146, 239, 0, 0, 0, 0, 73, 69,
                    78, 68, 174, 66, 96, 130, 0, 0, 0, 0,
                ],
            },
        ];
        for part in &expected {
            assert!(peer.clipboard.take().is_none());
            peer.receive(ClipboardPdu::FormatDataResponse(part.response()));
        }
        assert_eq!(peer.clipboard.take(), Some(expected.clone()));
        assert!(peer.clipboard.offer(&mut peer.client, expected).is_some());
    }

    #[test]
    fn slow_optional_format_releases_the_text_without_reconnecting() {
        let mut peer = Peer::new();
        peer.formats(&[
            ClipboardFormat::new(ClipboardFormatId::CF_UNICODETEXT),
            ClipboardFormat::new(ClipboardFormatId::CF_DIB),
        ]);
        peer.receive(ClipboardPdu::FormatDataResponse(
            OwnedFormatDataResponse::new_unicode_string("ok"),
        ));
        assert!(peer.clipboard.recovery_deadline().is_some());
        assert_eq!(
            peer.clipboard.timed_out(),
            Some(vec![ClipboardPart::Text { text: "ok".into() }])
        );
        assert!(peer.clipboard.recovery_deadline().is_none());
        peer.receive(ClipboardPdu::FormatDataResponse(
            OwnedFormatDataResponse::new_data(vec![9]),
        ));
        assert!(peer.clipboard.take().is_none());
    }

    #[test]
    fn obsolete_responses_and_failed_preferred_images_do_not_replace_a_new_copy() {
        let mut peer = Peer::new();
        peer.formats(&[ClipboardFormat::new(ClipboardFormatId::CF_UNICODETEXT)]);
        peer.formats(&[
            ClipboardFormat::new(ClipboardFormatId::CF_DIBV5),
            ClipboardFormat::new(ClipboardFormatId::CF_DIB),
        ]);
        assert!(peer.clipboard.recovery_deadline().is_some());
        peer.receive(ClipboardPdu::FormatDataResponse(
            OwnedFormatDataResponse::new_unicode_string("stale"),
        ));
        assert!(peer.clipboard.recovery_deadline().is_none());
        assert_eq!(peer.clipboard.waiting, Some(Kind::DibV5));
        peer.receive(ClipboardPdu::FormatDataResponse(
            OwnedFormatDataResponse::new_error(),
        ));
        peer.receive(ClipboardPdu::FormatDataResponse(
            OwnedFormatDataResponse::new_data(vec![9]),
        ));
        assert_eq!(
            peer.clipboard.take(),
            Some(vec![ClipboardPart::Dib { data: vec![9] }])
        );
    }

    #[test]
    fn clipboard_files_are_copied_in_order_with_stream_ids_and_bounded_reads() {
        let mut peer = Peer::new();
        peer.formats(&[ClipboardFormat::new(ClipboardFormatId(0xc100))
            .with_name(ClipboardFormatName::FILE_LIST)]);
        let list = PackedFileList {
            files: vec![
                FileDescriptor::new("empty").with_file_size(0),
                FileDescriptor::new("two.txt"),
            ],
        };
        peer.receive(ClipboardPdu::FormatDataResponse(
            OwnedFormatDataResponse::new_file_list(&list).unwrap(),
        ));
        assert_eq!(peer.clipboard.stream, 1);
        assert!(peer.clipboard.received.is_empty());
        peer.receive(ClipboardPdu::FileContentsResponse(
            FileContentsResponse::new_size_response(1, 5),
        ));
        peer.receive(ClipboardPdu::FileContentsResponse(
            FileContentsResponse::new_data_response(2, b"ab".to_vec()),
        ));
        assert!(peer.clipboard.take().is_none());
        assert_eq!(peer.clipboard.stream, 3);
        peer.receive(ClipboardPdu::FileContentsResponse(
            FileContentsResponse::new_data_response(3, b"cde".to_vec()),
        ));
        let files = peer.clipboard.take().unwrap();
        assert_eq!(
            files,
            vec![
                ClipboardPart::File {
                    name: "empty".into(),
                    data: vec![]
                },
                ClipboardPart::File {
                    name: "two.txt".into(),
                    data: b"abcde".to_vec()
                }
            ]
        );
        assert!(peer.clipboard.offer(&mut peer.client, files).is_some());
        let mut request = FileContentsRequest {
            stream_id: 11,
            index: 1,
            flags: FileContentsFlags::SIZE,
            position: 0,
            requested_size: 8,
            data_id: None,
        };
        assert_eq!(
            peer.clipboard.read(request.clone()).data_as_size().unwrap(),
            5
        );
        request.flags = FileContentsFlags::RANGE;
        request.requested_size = 2;
        assert_eq!(peer.clipboard.read(request.clone()).data(), b"ab");
        request.requested_size = 3;
        request.position = 2;
        assert_eq!(peer.clipboard.read(request.clone()).data(), b"cde");
        peer.clipboard.handle(&mut peer.client, ClipEvent::Lock(42));
        request.data_id = Some(42);
        assert_eq!(peer.clipboard.read(request.clone()).data(), b"cde");
        peer.clipboard
            .handle(&mut peer.client, ClipEvent::Unlock(42));
        assert_eq!(peer.clipboard.read(request.clone()).data(), b"cde");
        peer.clipboard.handle(&mut peer.client, ClipEvent::Lock(42));
        let newer = vec![
            ClipboardPart::File {
                name: "empty".into(),
                data: vec![],
            },
            ClipboardPart::File {
                name: "new".into(),
                data: b"12345".to_vec(),
            },
        ];
        peer.clipboard.offer(&mut peer.client, newer);
        assert_eq!(peer.clipboard.read(request.clone()).data(), b"cde");
        peer.clipboard
            .handle(&mut peer.client, ClipEvent::Unlock(42));
        assert!(peer.clipboard.read(request.clone()).is_error());
        request.data_id = None;
        let size = FileContentsRequest {
            flags: FileContentsFlags::SIZE,
            position: 0,
            requested_size: 8,
            ..request.clone()
        };
        assert_eq!(peer.clipboard.read(size).data_as_size().unwrap(), 5);
        assert!(peer.clipboard.read(request.clone()).is_error());
        request.index = 4;
        assert!(peer.clipboard.read(request).is_error());
    }

    #[test]
    fn legacy_dib_keeps_rgb_masks_and_pixels_without_the_v5_header() {
        let mut data = vec![0; 128];
        data[0] = 124;
        data[14] = 32;
        data[16] = 3;
        data[42] = 255;
        data[124..].copy_from_slice(&[1, 2, 3, 255]);
        let clip = Clipboard {
            local: vec![ClipboardPart::DibV5 { data }],
            ..Default::default()
        };
        let response = clip.requested_format(ClipboardFormatId::CF_DIB);
        assert_eq!(response.data()[0], 40);
        assert_eq!(response.data()[42], 255);
        assert_eq!(&response.data()[52..], &[1, 2, 3, 255]);
        assert!(clip.requested_format(HTML).is_error());
    }

    #[test]
    fn reject_unsafe_file_names_and_oversize_transfers() {
        for name in ["..", "../private", "dir\\file", "C:secret", "NUL", "a\0b"] {
            assert!(!valid_offer(&[ClipboardPart::File {
                name: name.into(),
                data: vec![]
            }]));
        }
        assert!(!Clipboard::default().start_files(vec![
            FileDescriptor::new("big").with_file_size(MAX_TRANSFER as u64 + 1)
        ]));
    }
}
