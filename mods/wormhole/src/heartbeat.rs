//! A local region can only trust a remote endpoint that continued ticking after
//! observation began. The worlds' clocks may have entirely different origins.
#[derive(Clone, Copy, Debug, Default)]
pub struct Heartbeat {
    local: Option<u64>,
    peer: Option<u64>,
    renewed: Option<u64>,
}

impl Heartbeat {
    pub fn observe(&mut self, local: u64, peer: Option<u64>) {
        if self.local.is_none_or(|t| t.abs_diff(local) > 2) || peer.is_none() {
            self.renewed = None;
        } else if self.peer != peer {
            self.renewed = Some(local);
        }
        self.local = Some(local);
        self.peer = peer;
    }

    pub fn live(self, local: u64) -> bool {
        self.renewed.is_some_and(|t| t.abs_diff(local) <= 2)
    }
}
