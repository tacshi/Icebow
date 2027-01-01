//! Frames written as the other end can take them: whole, in parts, or as less when it is too old to
//! join them.

use anyhow::{Result, bail};
use icebow_proto::{
    Answer, Feature, Frame, Hello, Item, MAX_FRAME, MAX_JOINED_FRAME, TeamSnapshot, encode_wire_bytes, try_encode_wire,
};

/// What the other end said it can take. Nothing until it said hello.
#[derive(Default)]
pub(super) struct Takes {
    event_parts: bool,
    response_parts: bool,
    frame_parts: bool,
    compress: bool,
    /// It reads the boards of teams itself, so a team goes to it without posts.
    pub(super) board_reads: bool,
    pub(super) plugin_audio: bool,
}

impl Takes {
    /// What `theirs` says, when what is sent goes `far`: on this computer nothing is won by making it
    /// shorter.
    pub(super) fn of(theirs: &Hello, far: bool) -> Self {
        Self {
            event_parts: theirs.has(Feature::EventParts),
            response_parts: theirs.has(Feature::ResponseParts),
            frame_parts: theirs.has(Feature::FrameParts),
            compress: far && theirs.has(Feature::Deflate),
            board_reads: theirs.has(Feature::BoardReads),
            plugin_audio: theirs.has(Feature::PluginAudio),
        }
    }

    pub(super) fn compresses(&self) -> bool {
        self.compress
    }

    /// `frame` as it goes to all who take the same, unless it is too long to go whole.
    pub(super) fn whole(&self, frame: &Frame) -> Option<Vec<u8>> {
        let mut wire = vec![0; 4];
        serde_json::to_writer(&mut wire, frame).ok()?;
        self.close(&mut wire, 0).then_some(wire)
    }

    /// Makes one frame of what `out` holds from `start` on, after the four bytes for its length. Gives
    /// whether it is short enough.
    fn close(&self, out: &mut Vec<u8>, start: usize) -> bool {
        let body = &out[start + 4..];
        if body.len() > MAX_FRAME {
            return false;
        }
        let length = body.len() as u32;
        if self.compress
            && gets_shorter(body)
            && let Ok(shorter) = encode_wire_bytes(body, true)
        {
            out.truncate(start);
            out.extend_from_slice(&shorter);
        } else {
            out[start..start + 4].copy_from_slice(&length.to_be_bytes());
        }
        true
    }

    pub(super) fn encode(&self, frame: &Frame, out: &mut Vec<u8>) -> Result<()> {
        let start = out.len();
        out.extend_from_slice(&[0; 4]);
        serde_json::to_writer(&mut *out, frame)?;
        if self.close(out, start) {
            return Ok(());
        }
        let wire = out.split_off(start + 4);
        out.truncate(start);
        let length = wire.len();
        match frame {
            Frame::Event(_) if self.event_parts => {}
            Frame::Event(_) => {
                let bye = Frame::Bye { reason: "Update this app to read the host's session history.".into() };
                out.extend_from_slice(&try_encode_wire(&serde_json::to_value(bye)?, false)?);
                bail!("The client cannot receive a paged event.")
            }
            Frame::Res { .. } if self.response_parts && length <= MAX_JOINED_FRAME => {}
            Frame::Res { id, .. } => {
                let refused =
                    Frame::Res { id: *id, answer: Answer::Error("This response is too large to send.".into()) };
                out.extend_from_slice(&try_encode_wire(&serde_json::to_value(refused)?, false)?);
                return Ok(());
            }
            Frame::Item { session, seq, at, .. } => {
                let fallback = Frame::Item {
                    session: session.clone(),
                    seq: *seq,
                    at: *at,
                    item: Item::Step {
                        text: "An item in this session was too large to send.".into(),
                        moment: true,
                        detail: None,
                    },
                };
                out.extend_from_slice(&try_encode_wire(&serde_json::to_value(fallback)?, false)?);
                return Ok(());
            }
            _ if self.frame_parts && length <= MAX_JOINED_FRAME => {}
            Frame::Team(team) => return self.encode_less_of(team, length - MAX_FRAME, out),
            _ => bail!("This response exceeds the protocol frame limit."),
        }
        let mut rest = std::str::from_utf8(&wire)?;
        while !rest.is_empty() {
            // The serialized JSON has no literal control bytes. Quoting it can at most double its length.
            let end = rest.floor_char_boundary((MAX_FRAME / 3).min(rest.len()));
            let (text, remaining) = rest.split_at(end);
            let last = remaining.is_empty();
            let text = text.to_owned();
            let part = if matches!(frame, Frame::Res { .. }) {
                Frame::ResponsePart { text, last }
            } else {
                Frame::EventPart { text, last }
            };
            let encoded = try_encode_wire(&serde_json::to_value(part)?, self.compress)?;
            out.extend_from_slice(&encoded);
            rest = remaining;
        }
        Ok(())
    }

    /// Writes `team`, which is `over` by so many bytes, without its oldest posts. Without any it can
    /// still be too long: then the app goes on with what it knows of the team.
    fn encode_less_of(&self, team: &TeamSnapshot, mut over: usize, out: &mut Vec<u8>) -> Result<()> {
        let mut older = 0;
        for post in &team.posts {
            if over == 0 {
                break;
            }
            over = over.saturating_sub(serde_json::to_vec(post)?.len());
            older += 1;
        }
        if over > 0 {
            crate::host_log!("the team of {} is too long for an app that has to be updated", team.root.0);
            return Ok(());
        }
        let mut team = team.clone();
        team.posts.drain(..older);
        self.encode(&Frame::Team(Box::new(team)), out)
    }
}

/// Whether compressing `body` is worth its while. A picture or a sound, which is most of a frame that
/// holds one, is as short as it gets, and its letters would come down by a quarter at best. What is in
/// the middle tells.
fn gets_shorter(body: &[u8]) -> bool {
    const SAMPLE: usize = 4 * 1024;
    if body.len() < 4 * SAMPLE {
        return true;
    }
    let middle = &body[(body.len() - SAMPLE) / 2..][..SAMPLE];
    encode_wire_bytes(middle, true).is_ok_and(|shorter| shorter.len() * 10 < SAMPLE * 7)
}

#[cfg(test)]
mod tests {
    use icebow_proto::{BoardPost, Reader, SessionId, TeamTask};

    use super::*;

    fn team(posts: usize, tasks: u32) -> Frame {
        let long = "\"a\"\n".repeat(4 * 1024);
        let post = |seq: usize| BoardPost {
            seq: seq as u64,
            author: "user".into(),
            author_title: String::new(),
            mentions: Vec::new(),
            body: long.clone(),
            at_ms: 0,
        };
        let task = |id| TeamTask { id, details: long.clone(), ..TeamTask::default() };
        Frame::Team(Box::new(TeamSnapshot {
            root: SessionId("w-lead".into()),
            title: "Build search".into(),
            members: Vec::new(),
            posts: (1..=posts).map(post).collect(),
            newest_post: posts as u64,
            tasks: (1..=tasks).map(task).collect(),
            wakes_paused: false,
            updated_ms: 1,
        }))
    }

    fn sent(takes: &Takes, frame: &Frame) -> Vec<Frame> {
        let mut out = Vec::new();
        takes.encode(frame, &mut out).unwrap();
        let mut reader = Reader::default();
        reader.feed(&out);
        std::iter::from_fn(|| reader.next_frame().unwrap())
            .map(|frame| serde_json::from_value(frame).unwrap())
            .collect()
    }

    #[test]
    fn a_team_of_any_length_comes_whole_in_parts() {
        let long = team(0, 100);
        let parts = sent(&Takes::of(&Hello::ours("test"), true), &long);
        assert!(parts.len() > 1);
        let mut joined = String::new();
        for (at, part) in parts.iter().enumerate() {
            let Frame::EventPart { text, last } = part else { panic!("a part") };
            joined.push_str(text);
            assert_eq!(*last, at + 1 == parts.len());
        }
        assert_eq!(serde_json::from_str::<Frame>(&joined).unwrap(), long);
    }

    #[test]
    fn an_app_that_joins_no_parts_gets_the_newest_posts_that_fit_and_stays_connected() {
        let older = Takes::of(&Hello::ours("test").without(Feature::FrameParts), true);
        let [Frame::Team(team_sent)] = &sent(&older, &team(100, 0))[..] else { panic!("one team") };
        let seqs: Vec<u64> = team_sent.posts.iter().map(|post| post.seq).collect();
        assert!(seqs.len() > 30, "{seqs:?}");
        assert_eq!(seqs, (101 - seqs.len() as u64..=100).collect::<Vec<_>>());

        assert_eq!(sent(&older, &team(100, 100)), []);
    }

    #[test]
    fn only_what_goes_far_and_gets_shorter_is_compressed() {
        let is_shorter = |takes: &Takes, frame: &Frame| {
            let mut out = Vec::new();
            takes.encode(frame, &mut out).unwrap();
            assert_eq!(takes.whole(frame).unwrap(), out);
            out.len() < serde_json::to_vec(frame).unwrap().len()
        };
        let output = |data: Vec<u8>| Frame::Output {
            terminal: icebow_proto::TerminalId("t-1".into()),
            data: icebow_proto::Bytes(data),
            fresh: false,
        };
        let mut state = 7_u64;
        let noise = std::iter::repeat_with(|| {
            state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (state >> 56) as u8
        });
        let picture = output(noise.take(64 * 1024).collect());
        let words = output("All of the tests pass.\n".repeat(4096).into_bytes());
        let (far, near) = (Takes::of(&Hello::ours("test"), true), Takes::of(&Hello::ours("test"), false));
        assert!(is_shorter(&far, &words) && !is_shorter(&near, &words));
        assert!(!is_shorter(&far, &picture));
    }
}
