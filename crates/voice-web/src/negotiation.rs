//! Client-side SDP negotiation rules for the Miackalvin SFU (pure logic).
//!
//! - The client offers whenever its *own* tracks change (join, camera,
//!   screen share). Only one local offer may be in flight; further changes
//!   are coalesced into one follow-up offer.
//! - The SFU offers (`ServerOffer`) when remote tracks change. A server
//!   offer that arrives while our offer is in flight is **ignored**: the SFU
//!   rolls its own offer back when it receives ours and re-offers after
//!   answering (we are the "impolite" peer, the SFU is "polite").

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Negotiator {
    local_offer_pending: bool,
    renegotiate: bool,
}

impl Negotiator {
    pub fn new() -> Self {
        Self::default()
    }

    /// Local tracks changed. Returns true if an offer should be created
    /// now; otherwise it is queued until the pending answer arrives.
    pub fn want_offer(&mut self) -> bool {
        if self.local_offer_pending {
            self.renegotiate = true;
            false
        } else {
            true
        }
    }

    /// Our offer was sent to the SFU.
    pub fn offer_sent(&mut self) {
        self.local_offer_pending = true;
    }

    /// Creating/sending the offer failed; allow a new attempt.
    pub fn offer_failed(&mut self) {
        self.local_offer_pending = false;
    }

    pub fn has_pending_offer(&self) -> bool {
        self.local_offer_pending
    }

    /// Whether an incoming `Answer` should be applied.
    pub fn accept_answer(&self) -> bool {
        self.local_offer_pending
    }

    /// The answer was applied. Returns true if a queued change needs a new offer.
    pub fn answer_applied(&mut self) -> bool {
        self.local_offer_pending = false;
        std::mem::take(&mut self.renegotiate)
    }

    /// Whether an incoming `ServerOffer` should be applied (glare rule).
    pub fn accept_server_offer(&self) -> bool {
        !self.local_offer_pending
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_offer_in_flight_and_coalescing() {
        let mut n = Negotiator::new();
        assert!(n.want_offer());
        n.offer_sent();
        assert!(n.has_pending_offer());
        // camera + screen started while waiting: one follow-up offer
        assert!(!n.want_offer());
        assert!(!n.want_offer());
        assert!(n.accept_answer());
        assert!(n.answer_applied());
        assert!(n.want_offer());
        n.offer_sent();
        assert!(!n.answer_applied());
        assert!(!n.accept_answer(), "stale answers are ignored");
    }

    #[test]
    fn glare_ignores_server_offer() {
        let mut n = Negotiator::new();
        assert!(n.accept_server_offer());
        assert!(n.want_offer());
        n.offer_sent();
        assert!(!n.accept_server_offer());
        n.answer_applied();
        assert!(n.accept_server_offer());
        n.offer_failed();
        assert!(n.want_offer());
    }
}
