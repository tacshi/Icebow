//! Android TV Voice over BLE (ATVV) protocol shared by the platform Bluetooth clients.

#[cfg(any(target_os = "windows", test))]
use crate::adpcm::{ImaAdpcmDecoder, parse_audio_sync};

pub(crate) const CMD_GET_CAPS: [u8; 6] = [0x0A, 0x01, 0x00, 0x00, 0x03, 0x03];
pub(crate) const CMD_MIC_OPEN: [u8; 2] = [0x0C, 0x00];
pub(crate) const CMD_MIC_CLOSE: u8 = 0x0D;

pub(crate) const CTL_AUDIO_STOP: u8 = 0x00;
pub(crate) const CTL_AUDIO_START: u8 = 0x04;
pub(crate) const CTL_START_SEARCH: u8 = 0x08;
pub(crate) const CTL_AUDIO_SYNC: u8 = 0x0A;

/// What a control notification asks of the Bluetooth client.
#[cfg(any(target_os = "windows", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ControlReply {
    Nothing,
    /// The remote is ready to talk: write [`CMD_MIC_OPEN`].
    OpenMic,
    /// The remote ended the stream itself.
    Ended,
}

/// One remote's voice stream, from opening the mic to closing it, with no Bluetooth in it.
#[cfg(any(target_os = "windows", test))]
#[derive(Debug, Default)]
pub(crate) struct VoiceSession {
    open: bool,
    id: Option<u8>,
    decoder: ImaAdpcmDecoder,
}

#[cfg(any(target_os = "windows", test))]
impl VoiceSession {
    pub(crate) fn open(&mut self) {
        self.open = true;
        self.decoder.reset();
    }

    /// Ends the stream and returns the command that closes the remote's mic.
    pub(crate) fn close(&mut self) -> Vec<u8> {
        self.open = false;
        match self.id.take() {
            Some(id) => vec![CMD_MIC_CLOSE, id],
            None => vec![CMD_MIC_CLOSE],
        }
    }

    /// Decodes an audio notification, or `None` when nobody is listening.
    pub(crate) fn audio(&mut self, bytes: &[u8]) -> Option<Vec<f32>> {
        if !self.open || bytes.is_empty() {
            return None;
        }
        let mut pcm = Vec::with_capacity(bytes.len() * 2);
        self.decoder.decode_atvv_bytes(bytes, &mut pcm);
        Some(pcm)
    }

    pub(crate) fn control(&mut self, bytes: &[u8]) -> ControlReply {
        match bytes.first().copied() {
            Some(CTL_START_SEARCH) if self.open => {
                self.decoder.reset();
                return ControlReply::OpenMic;
            }
            Some(CTL_AUDIO_START) => {
                self.decoder.reset();
                self.id = bytes.get(3).copied();
            }
            Some(CTL_AUDIO_SYNC) => {
                if let Some((predictor, step_index)) = parse_audio_sync(bytes) {
                    self.decoder.sync(predictor, step_index);
                }
            }
            Some(CTL_AUDIO_STOP) => {
                self.open = false;
                self.id = None;
                return ControlReply::Ended;
            }
            _ => {}
        }
        ControlReply::Nothing
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voice_session_opens_decodes_and_closes_with_the_remotes_session_id() {
        let mut session = VoiceSession::default();
        assert_eq!(session.audio(&[0x70]), None, "audio nobody asked for is dropped");
        assert_eq!(session.control(&[CTL_START_SEARCH]), ControlReply::Nothing);

        session.open();
        assert_eq!(session.control(&[CTL_START_SEARCH]), ControlReply::OpenMic);
        assert_eq!(session.control(&[CTL_AUDIO_START, 0x03, 0x02, 0x2A]), ControlReply::Nothing);
        assert_eq!(session.audio(&[0x70, 0x08]).map(|pcm| pcm.len()), Some(4), "two samples to a byte");
        assert_eq!(session.close(), vec![CMD_MIC_CLOSE, 0x2A]);
        assert_eq!(session.audio(&[0x70]), None);
        assert_eq!(session.close(), vec![CMD_MIC_CLOSE], "the session id is used once");
    }

    #[test]
    fn voice_session_ends_when_the_remote_stops_and_resyncs_mid_stream() {
        let mut session = VoiceSession::default();
        session.open();
        assert_eq!(session.control(&[CTL_AUDIO_SYNC, 0x40, 0x00, 0x00]), ControlReply::Nothing);
        let pcm = session.audio(&[0x00]).unwrap();
        assert!((pcm[0] - 0.5).abs() < 0.01, "decoding resumes from the synced predictor, got {}", pcm[0]);

        assert_eq!(session.control(&[CTL_AUDIO_STOP]), ControlReply::Ended);
        assert_eq!(session.audio(&[0x00]), None);
        assert_eq!(session.control(&[]), ControlReply::Nothing);
    }
}
