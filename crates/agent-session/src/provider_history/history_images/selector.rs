//! Opaque selectors locate a physical JSONL row inside the requested history.
use super::*;

pub(super) struct Selector<'a> {
    pub segment: &'a str,
    pub offset: u64,
    pub source: &'a str,
    pub digest: &'a str,
}

pub(super) fn format_id(segment: &str, offset: u64, source: usize, digest: &str) -> String {
    format!("{segment}.{offset}.{source}.{digest}")
}

impl<'a> Selector<'a> {
    pub fn parse(id: &'a str) -> Result<Self, ImageReadError> {
        let parts: [&str; 4] = id
            .split('.')
            .collect::<Vec<_>>()
            .try_into()
            .map_err(|_| ImageReadError::Unavailable)?;
        if parts[0].len() != 16
            || parts[3].len() != 32
            || !parts[0]
                .bytes()
                .chain(parts[3].bytes())
                .all(|b| b.is_ascii_hexdigit())
        {
            return Err(ImageReadError::Unavailable);
        }
        let offset = parts[1]
            .parse::<u64>()
            .map_err(|_| ImageReadError::Unavailable)?;

        Ok(Self {
            segment: parts[0],
            offset,
            source: parts[2],
            digest: parts[3],
        })
    }

    pub fn session(
        &self,
        catalog: &HistoryCatalog,
        history_id: &str,
    ) -> Result<HistorySession, ImageReadError> {
        let direct = catalog.direct_session(history_id);
        let matched_direct = direct
            .as_ref()
            .filter(|session| segment_key(session) == self.segment);
        let snapshot = matched_direct.is_none().then(|| catalog.snapshot());
        let session = if let Some(session) = matched_direct {
            session
        } else {
            snapshot
                .as_ref()
                .and_then(|snapshot| snapshot.incremental_segments.get(history_id))
                .ok_or(ImageReadError::Unavailable)?
                .iter()
                .find(|s| segment_key(s) == self.segment)
                .ok_or(if direct.is_some() {
                    ImageReadError::Unavailable
                } else {
                    ImageReadError::Deleted
                })?
        };
        catalog
            .check_claude_source(session)
            .and_then(|()| catalog.local_source(session))
            .map_err(|_| ImageReadError::Unavailable)?;

        Ok(session.clone())
    }

    pub fn line(&self, session: &HistorySession) -> Result<Vec<u8>, ImageReadError> {
        let offset = self.offset;
        let mut file = if session.agy_session_id.is_some() {
            agy::open_preview_transcript(session).ok_or(ImageReadError::Unavailable)?
        } else {
            fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(&session.transcript_path)
                .map_err(image_io_error)?
        };
        let metadata = file.metadata().map_err(image_io_error)?;
        if !metadata.is_file() || offset >= metadata.len() {
            return Err(ImageReadError::Deleted);
        }
        if offset > 0 {
            file.seek(SeekFrom::Start(offset - 1))
                .map_err(image_io_error)?;
            let mut boundary = [0];
            file.read_exact(&mut boundary).map_err(image_io_error)?;
            if boundary != *b"\n" {
                return Err(ImageReadError::Deleted);
            }
        }
        file.seek(SeekFrom::Start(offset)).map_err(image_io_error)?;
        let mut line = Vec::new();
        if read_image_line(&mut BufReader::new(file), &mut line).map_err(image_io_error)?
            != BoundedLine::Line
        {
            return Err(ImageReadError::Unavailable);
        }

        Ok(line)
    }
}
