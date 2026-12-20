use std::collections::BTreeMap;

pub(super) const UNSEEN: u64 = 1024;

pub(super) struct InboundIds {
    next: u64,
    unseen: BTreeMap<u32, u32>,
    held: u64,
    cap: u64,
}

impl InboundIds {
    pub(super) fn new(first: u32, cap: u64) -> Self {
        Self {
            next: u64::from(first),
            unseen: BTreeMap::new(),
            held: 0,
            cap,
        }
    }

    pub(super) fn take(&mut self, id: u32) -> bool {
        let wide = u64::from(id);
        if wide >= self.next {
            if !(wide - self.next).is_multiple_of(2) {
                return false;
            }
            if wide > self.next {
                self.unseen.insert(self.next as u32, id - 2);
                self.held += (wide - self.next) / 2;
                self.forget_oldest();
            }
            self.next = wide + 2;
            return true;
        }
        let Some((&start, &end)) = self.unseen.range(..=id).next_back() else {
            return false;
        };
        if id > end || !(id - start).is_multiple_of(2) {
            return false;
        }
        self.unseen.remove(&start);
        if start < id {
            self.unseen.insert(start, id - 2);
        }
        if id < end {
            self.unseen.insert(id + 2, end);
        }
        self.held -= 1;
        true
    }

    fn forget_oldest(&mut self) {
        while self.held > self.cap {
            let Some((start, end)) = self.unseen.pop_first() else {
                return;
            };
            let count = u64::from(end - start) / 2 + 1;
            let excess = self.held - self.cap;
            if count > excess {
                self.unseen.insert(start + 2 * excess as u32, end);
                self.held -= excess;
            } else {
                self.held -= count;
            }
        }
    }

    #[cfg(test)]
    fn held(&self) -> u64 {
        self.held
    }
}

#[cfg(test)]
mod tests;
