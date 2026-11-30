//! A small fixed-delay jitter buffer for Opus packets, keyed by RTP
//! timestamp (48 kHz units).

use std::collections::BTreeMap;

/// What to feed the decoder next.
#[derive(Debug, PartialEq, Eq)]
pub enum Next {
    /// Decode this packet.
    Packet(Vec<u8>),
    /// A packet is missing: run packet-loss concealment for one frame.
    Lost,
    /// Nothing to play (not started, or the talk spurt ended).
    Empty,
}

#[derive(Debug)]
pub struct JitterBuffer {
    packets: BTreeMap<u64, Vec<u8>>,
    /// Timestamp of the next packet to play.
    next_ts: Option<u64>,
    playing: bool,
    /// Packets to accumulate before starting playout.
    target: usize,
    /// Upper bound before we skip ahead to cut latency.
    max: usize,
    /// Consecutive concealed frames in the current gap.
    concealed: u32,
    pub lost: u64,
    pub late: u64,
    pub received: u64,
}

/// Samples per 20 ms frame (the step we assume for concealment).
const STEP: u64 = 960;
/// A gap longer than this is a new talk spurt (DTX / VAD-gated sender), not loss.
const MAX_CONCEAL_FRAMES: u32 = 5;

impl JitterBuffer {
    pub fn new(target_frames: usize) -> Self {
        let target = target_frames.max(1);
        Self {
            packets: BTreeMap::new(),
            next_ts: None,
            playing: false,
            target,
            max: target * 4 + 4,
            concealed: 0,
            lost: 0,
            late: 0,
            received: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.packets.len()
    }

    pub fn is_empty(&self) -> bool {
        self.packets.is_empty()
    }

    pub fn is_playing(&self) -> bool {
        self.playing
    }

    pub fn push(&mut self, ts: u64, data: Vec<u8>) {
        if let Some(next) = self.next_ts {
            if self.playing && ts < next {
                self.late += 1;
                return;
            }
        }
        self.received += 1;
        self.packets.insert(ts, data);
        if self.packets.len() > self.max {
            // Too much latency built up: drop the oldest down to the target.
            while self.packets.len() > self.target {
                self.packets.pop_first();
            }
            self.next_ts = self.packets.first_key_value().map(|(t, _)| *t);
        }
    }

    /// Advance after decoding `samples` from the packet returned by [`Self::next`].
    pub fn advance(&mut self, samples: u64) {
        if let Some(t) = self.next_ts.as_mut() {
            *t += samples.max(1);
        }
    }

    pub fn next(&mut self) -> Next {
        if !self.playing {
            if self.packets.len() < self.target {
                return Next::Empty;
            }
            self.playing = true;
            self.concealed = 0;
            self.next_ts = self.packets.first_key_value().map(|(t, _)| *t);
        }
        let Some(next) = self.next_ts else {
            self.playing = false;
            return Next::Empty;
        };
        while let Some((&ts, _)) = self.packets.first_key_value() {
            if ts < next {
                self.packets.pop_first();
                self.late += 1;
            } else {
                break;
            }
        }
        match self.packets.first_key_value().map(|(t, _)| *t) {
            None => {
                // Underrun: stop and re-buffer.
                self.playing = false;
                self.next_ts = None;
                Next::Empty
            }
            Some(ts) if ts == next => {
                self.concealed = 0;
                Next::Packet(self.packets.pop_first().map(|(_, d)| d).unwrap_or_default())
            }
            Some(ts) => {
                let gap_frames = (ts - next) / STEP;
                if gap_frames > u64::from(MAX_CONCEAL_FRAMES)
                    || self.concealed >= MAX_CONCEAL_FRAMES
                {
                    // New talk spurt: jump to it.
                    self.next_ts = Some(ts);
                    self.concealed = 0;
                    Next::Packet(self.packets.pop_first().map(|(_, d)| d).unwrap_or_default())
                } else {
                    self.concealed += 1;
                    self.lost += 1;
                    self.next_ts = Some(next + STEP);
                    Next::Lost
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pkt(v: u8) -> Vec<u8> {
        vec![v]
    }

    #[test]
    fn buffers_then_plays_in_order() {
        let mut jb = JitterBuffer::new(2);
        jb.push(960, pkt(2));
        assert_eq!(jb.next(), Next::Empty);
        jb.push(0, pkt(1));
        assert_eq!(jb.next(), Next::Packet(pkt(1)));
        jb.advance(960);
        assert_eq!(jb.next(), Next::Packet(pkt(2)));
        jb.advance(960);
        // underrun → stops
        assert_eq!(jb.next(), Next::Empty);
        assert!(!jb.is_playing());
    }

    #[test]
    fn conceals_short_gaps_and_jumps_long_ones() {
        let mut jb = JitterBuffer::new(1);
        jb.push(0, pkt(0));
        jb.push(2 * 960, pkt(2));
        assert_eq!(jb.next(), Next::Packet(pkt(0)));
        jb.advance(960);
        assert_eq!(jb.next(), Next::Lost);
        assert_eq!(jb.next(), Next::Packet(pkt(2)));
        jb.advance(960);
        assert_eq!(jb.lost, 1);
        // late packet is dropped
        jb.push(960, pkt(1));
        assert_eq!(jb.late, 1);
        // long silence gap (sender stopped transmitting) → jump
        jb.push(100 * 960, pkt(100));
        assert_eq!(jb.next(), Next::Packet(pkt(100)));
    }

    #[test]
    fn caps_latency() {
        let mut jb = JitterBuffer::new(2);
        for i in 0..40u64 {
            jb.push(i * 960, pkt(i as u8));
        }
        assert!(jb.len() <= 12);
        match jb.next() {
            Next::Packet(p) => assert!(p[0] >= 28),
            other => panic!("{other:?}"),
        }
    }
}
