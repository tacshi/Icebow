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
    pub(super) fn of(theirs: &Hello) -> Self {
        Self {
            event_parts: theirs.has(Feature::EventParts),
            response_parts: theirs.has(Feature::ResponseParts),
            frame_parts: theirs.has(Feature::FrameParts),
            compress: theirs.has(Feature::Deflate),
            board_reads: theirs.has(Feature::BoardReads),
            plugin_audio: theirs.has(Feature::PluginAudio),
        }
    }

    pub(super) fn encode(&self, frame: &Frame, out: &mut Vec<u8>) -> Result<()> {
        let mut wire = vec![0; 4];
        serde_json::to_writer(&mut wire, frame)?;
        let length = wire.len() - 4;
        if length <= MAX_FRAME {
            if self.compress {
                let framed = encode_wire_bytes(&wire[4..], true)?;
                out.extend_from_slice(&framed);
            } else {
                wire[..4].copy_from_slice(&(length as u32).to_be_bytes());
                out.extend_from_slice(&wire);
            }
            return Ok(());
        }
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
        let mut rest = std::str::from_utf8(&wire[4..])?;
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
        let parts = sent(&Takes::of(&Hello::ours("test")), &long);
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
        let older = Takes::of(&Hello::ours("test").without(Feature::FrameParts));
        let [Frame::Team(team_sent)] = &sent(&older, &team(100, 0))[..] else { panic!("one team") };
        let seqs: Vec<u64> = team_sent.posts.iter().map(|post| post.seq).collect();
        assert!(seqs.len() > 30, "{seqs:?}");
        assert_eq!(seqs, (101 - seqs.len() as u64..=100).collect::<Vec<_>>());

        assert_eq!(sent(&older, &team(100, 100)), []);
    }
}
