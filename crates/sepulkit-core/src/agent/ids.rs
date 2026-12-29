//! IDs without a clock and without the system's randomness.

use uuid::Uuid;

use crate::{
    id::{ExecutionId, PromptId, RequestId},
    time::Timestamp,
};

/// When this request was made. `None` if somebody else has chosen its ID.
pub(super) fn time_of(request: RequestId) -> Option<Timestamp> {
    let (seconds, nanos) = request.0.get_timestamp()?.to_unix();
    Some(Timestamp(seconds * 1_000 + u64::from(nanos) / 1_000_000))
}

/// The same seed and the same times give the same IDs.
#[derive(Clone, Debug)]
pub(super) struct Ids {
    random: u64,
    time: Timestamp,
    /// How many IDs were made at this time. It keeps them in order.
    count: u16,
}

impl Ids {
    pub fn new(seed: u64) -> Self {
        Self {
            random: seed,
            time: Timestamp::default(),
            count: 0,
        }
    }

    pub fn execution(&mut self, now: Timestamp) -> ExecutionId {
        ExecutionId(self.next(now))
    }

    pub fn request(&mut self, now: Timestamp) -> RequestId {
        RequestId(self.next(now))
    }

    /// For what Sepulkit itself says.
    pub fn prompt(&mut self, now: Timestamp) -> PromptId {
        PromptId(self.next(now))
    }

    fn next(&mut self, now: Timestamp) -> Uuid {
        if now > self.time {
            self.time = now;
            self.count = 0;
        }
        self.count += 1;
        // Version 7: the time, then 12 bits that sort IDs of the same millisecond, then chance.
        let mut rest = [0; 10];
        rest[..2].copy_from_slice(&(self.count & 0x0fff).to_be_bytes());
        rest[2..].copy_from_slice(&self.random().to_be_bytes());
        uuid::Builder::from_unix_timestamp_millis(self.time.0, &rest).into_uuid()
    }

    /// SplitMix64.
    fn random(&mut self) -> u64 {
        self.random = self.random.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut mixed = self.random;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        mixed ^ (mixed >> 31)
    }

    /// From 0 up to 1.
    pub fn fraction(&mut self) -> f64 {
        (self.random() >> 32) as f64 / f64::from(u32::MAX)
    }
}
