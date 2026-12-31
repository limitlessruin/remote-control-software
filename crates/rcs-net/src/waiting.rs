//! Limits how many connections may be open without having proved the password.
use crate::limiter::source;
use std::{
    collections::HashMap,
    net::IpAddr,
    sync::{Arc, Mutex, PoisonError},
};

pub(crate) struct WaitingRoom {
    total: usize,
    /// Keeps one source from shutting everybody else out.
    per_source: usize,
    inside: Arc<Mutex<HashMap<IpAddr, usize>>>,
}

pub(crate) enum Entry {
    Enter(Place),
    /// The client first has to show that it receives what is sent to its address. That needs no
    /// memory here, and otherwise made-up addresses could fill the room.
    ProveAddress,
    Full,
}

/// Free again once dropped.
pub(crate) struct Place {
    inside: Arc<Mutex<HashMap<IpAddr, usize>>>,
    source: IpAddr,
}

impl Default for WaitingRoom {
    fn default() -> Self {
        Self::new(64, 16)
    }
}

impl WaitingRoom {
    pub fn new(total: usize, per_source: usize) -> Self {
        Self { total, per_source, inside: Arc::default() }
    }

    pub fn enter(&self, from: IpAddr, address_proved: bool) -> Entry {
        let source = source(from);
        let mut inside = self.inside.lock().unwrap_or_else(PoisonError::into_inner);
        let all: usize = inside.values().sum();
        let same = inside.get(&source).copied().unwrap_or_default();
        if all >= self.total || same >= self.per_source {
            return Entry::Full;
        }
        if !address_proved && (all >= self.total / 2 || same >= self.per_source / 2) {
            return Entry::ProveAddress;
        }
        *inside.entry(source).or_default() += 1;
        Entry::Enter(Place { inside: self.inside.clone(), source })
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let mut inside = self.inside.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(count) = inside.get_mut(&self.source) {
            *count -= 1;
            if *count == 0 {
                inside.remove(&self.source);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn enter(room: &WaitingRoom, from: &str, proved: bool) -> Result<Place, &'static str> {
        match room.enter(from.parse().unwrap(), proved) {
            Entry::Enter(place) => Ok(place),
            Entry::ProveAddress => Err("prove"),
            Entry::Full => Err("full"),
        }
    }

    #[test]
    fn one_source_cannot_take_every_place() {
        let room = WaitingRoom::new(8, 4);
        let mut places: Vec<_> =
            (0..4).map(|i| enter(&room, &format!("2408:1:2:3::{i}"), true).unwrap()).collect();
        assert_eq!(enter(&room, "2408:1:2:3:4::5", true).err(), Some("full"));
        places.extend((0..4).map(|i| enter(&room, &format!("10.0.0.{i}"), true).unwrap()));
        assert_eq!(enter(&room, "10.0.0.9", true).err(), Some("full"));
        places.remove(0);
        places.push(enter(&room, "10.0.0.9", true).unwrap());
        places.clear();
        assert!(room.inside.lock().unwrap().is_empty());
    }

    #[test]
    fn made_up_addresses_take_at_most_half() {
        let room = WaitingRoom::new(8, 4);
        // Not even the places of the address they pretend to have.
        let mut places: Vec<_> = (0..2).map(|_| enter(&room, "10.0.0.1", false).unwrap()).collect();
        assert_eq!(enter(&room, "10.0.0.1", false).err(), Some("prove"));
        places.push(enter(&room, "10.0.0.1", true).unwrap());
        places.push(enter(&room, "10.0.0.2", false).unwrap());
        assert_eq!(enter(&room, "10.0.0.3", false).err(), Some("prove"));
        places.push(enter(&room, "10.0.0.3", true).unwrap());
    }
}
