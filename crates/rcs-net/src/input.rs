//! Brings the input of all clients to the host without losing the release of a key or button.
use crate::session::HostEvent;
use rcs_protocol::{InputEvent, MouseButton};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};
use tokio::sync::mpsc::{
    error::{SendError, TrySendError},
    Sender,
};

/// More than a keyboard and a mouse have. A client gets no further keys pressed beyond that.
const MAX_HELD: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Control {
    Key(u16),
    Button(MouseButton),
}

impl Control {
    fn of(event: &InputEvent) -> Option<(Self, bool)> {
        match *event {
            InputEvent::Key { hid_usage, pressed } => Some((Self::Key(hid_usage), pressed)),
            InputEvent::MouseButton { button, pressed } => Some((Self::Button(button), pressed)),
            _ => None,
        }
    }

    fn release(self) -> InputEvent {
        match self {
            Self::Key(hid_usage) => InputEvent::Key { hid_usage, pressed: false },
            Self::Button(button) => InputEvent::MouseButton { button, pressed: false },
        }
    }
}

/// The keys and buttons each connection holds down, in the order they were pressed.
#[derive(Clone, Default)]
pub(crate) struct Held(Arc<Mutex<HashMap<usize, Vec<Control>>>>);

impl Held {
    fn lock(&self) -> MutexGuard<'_, HashMap<usize, Vec<Control>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Notes the change, and calls `forward` if the host should see it. Other changes wait until
    /// then, so the host sees them in the same order.
    fn update(&self, client: usize, control: Control, pressed: bool, forward: impl FnOnce()) {
        let mut clients = self.lock();
        if change(&mut clients, client, control, pressed) {
            forward();
        }
    }

    /// What `client` pressed last and still holds.
    fn last(&self, client: usize) -> Option<Control> {
        let mut clients = self.lock();
        let last = clients.get(&client).and_then(|own| own.last().copied());
        if last.is_none() {
            clients.remove(&client);
        }
        last
    }

    /// Forgets everything and returns the releases that are due.
    pub fn release_all(&self) -> Vec<InputEvent> {
        let mut due = Vec::new();
        for control in self.lock().drain().flat_map(|(_, held)| held.into_iter().rev()) {
            if !due.contains(&control) {
                due.push(control);
            }
        }
        due.into_iter().map(Control::release).collect()
    }
}

/// Returns whether the host should see it.
fn change(clients: &mut HashMap<usize, Vec<Control>>, client: usize, control: Control, pressed: bool) -> bool {
    if pressed {
        let own = clients.entry(client).or_default();
        // Keys repeat while they are held.
        if own.contains(&control) {
            return true;
        }
        if own.len() >= MAX_HELD {
            return false;
        }
        own.push(control);
        return true;
    }
    if let Some(own) = clients.get_mut(&client) {
        own.retain(|held| *held != control);
    }
    // Somebody else may still hold it.
    !clients.values().any(|held| held.contains(&control))
}

/// The input of one client on its way to the host's event queue.
pub(crate) struct ClientInput {
    client: usize,
    events: Sender<HostEvent>,
    held: Held,
    /// Motion that found the queue full. Later motion adds to it.
    motion: Option<InputEvent>,
}

type Sent = Result<(), SendError<()>>;

impl ClientInput {
    pub fn new(client: usize, events: Sender<HostEvent>, held: Held) -> Self {
        Self { client, events, held, motion: None }
    }

    /// Waits for the queue, except for motion. While it is full, only this client is read no
    /// further. Fails once the host is gone.
    pub async fn push(&mut self, event: InputEvent) -> Sent {
        if is_motion(&event) {
            self.motion = match self.motion.take() {
                None => Some(event),
                Some(waiting) => match add(&waiting, &event) {
                    Some(sum) => Some(sum),
                    None => {
                        self.events.reserve().await?.send(HostEvent::Input(waiting));
                        Some(event)
                    }
                },
            };
            self.try_flush();
            return Ok(());
        }
        // A click has to land where the pointer went before it.
        self.flush().await?;
        let permit = self.events.reserve().await?;
        match Control::of(&event) {
            Some((control, pressed)) => self.held.update(self.client, control, pressed, || {
                permit.send(HostEvent::Input(event));
            }),
            None => permit.send(HostEvent::Input(event)),
        }
        Ok(())
    }

    /// Call this now and then, or the last motion could wait for the next one.
    pub fn try_flush(&mut self) {
        let Some(motion) = self.motion.take() else { return };
        if let Err(TrySendError::Full(HostEvent::Input(motion))) = self.events.try_send(HostEvent::Input(motion)) {
            self.motion = Some(motion);
        }
    }

    async fn flush(&mut self) -> Sent {
        if let Some(motion) = self.motion.take() {
            self.events.reserve().await?.send(HostEvent::Input(motion));
        }
        Ok(())
    }

    /// Releases what the client still holds, the last pressed first.
    pub async fn finish(mut self) -> Sent {
        self.flush().await?;
        while let Some(control) = self.held.last(self.client) {
            self.push(control.release()).await?;
        }
        Ok(())
    }
}

/// Only its result matters, so it may be combined while the host is busy.
fn is_motion(event: &InputEvent) -> bool {
    use InputEvent::*;
    matches!(event, MouseMoveAbsolute { .. } | MouseMoveRelative { .. } | MouseWheel { .. })
}

fn add(first: &InputEvent, second: &InputEvent) -> Option<InputEvent> {
    use InputEvent::*;
    match (first, second) {
        (MouseMoveAbsolute { .. }, MouseMoveAbsolute { .. }) => Some(second.clone()),
        (MouseMoveRelative { dx, dy }, MouseMoveRelative { dx: x, dy: y }) => {
            Some(MouseMoveRelative { dx: dx.saturating_add(*x), dy: dy.saturating_add(*y) })
        }
        (MouseWheel { dx, dy }, MouseWheel { dx: x, dy: y }) => {
            Some(MouseWheel { dx: dx.saturating_add(*x), dy: dy.saturating_add(*y) })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::mpsc::{channel, Receiver};
    use InputEvent::{Key, MouseMoveAbsolute, MouseMoveRelative, MouseWheel};

    fn key(hid_usage: u16, pressed: bool) -> InputEvent {
        Key { hid_usage, pressed }
    }

    fn left(pressed: bool) -> InputEvent {
        InputEvent::MouseButton { button: MouseButton::Left, pressed }
    }

    fn drain(events: &mut Receiver<HostEvent>) -> Vec<InputEvent> {
        std::iter::from_fn(|| events.try_recv().ok())
            .map(|event| match event {
                HostEvent::Input(input) => input,
                other => panic!("{other:?}"),
            })
            .collect()
    }

    #[tokio::test]
    async fn a_shared_key_is_released_by_the_last_who_holds_it() {
        let (events, mut seen) = channel(64);
        let held = Held::default();
        let client = |id| ClientInput::new(id, events.clone(), held.clone());
        let (mut a, mut b, mut c) = (client(1), client(2), client(3));
        for client in [&mut a, &mut b, &mut c] {
            client.push(key(0xE0, true)).await.unwrap();
        }
        a.push(key(4, true)).await.unwrap();
        drain(&mut seen);
        a.push(key(0xE0, false)).await.unwrap();
        b.finish().await.unwrap();
        assert_eq!(drain(&mut seen), []);
        c.finish().await.unwrap();
        assert_eq!(drain(&mut seen), [key(0xE0, false)]);
        a.finish().await.unwrap();
        assert_eq!(drain(&mut seen), [key(4, false)]);
        assert!(held.lock().is_empty());
    }

    #[tokio::test]
    async fn a_client_holds_a_limited_number_of_keys() {
        let (events, mut seen) = channel(100_000);
        let held = Held::default();
        let mut client = ClientInput::new(1, events, held.clone());
        for hid in 0..=u16::MAX {
            client.push(key(hid, true)).await.unwrap();
        }
        assert_eq!(held.lock()[&1].len(), MAX_HELD);
        // Nothing was pressed that will not be released.
        let pressed = drain(&mut seen);
        client.finish().await.unwrap();
        let mut released = drain(&mut seen);
        released.reverse();
        assert_eq!(pressed.len(), MAX_HELD);
        assert!(pressed.iter().zip(&released).all(|(p, r)| Control::of(p).unwrap().0 == Control::of(r).unwrap().0));
    }

    #[tokio::test]
    async fn motion_adds_up_while_the_host_is_busy() {
        let (events, mut seen) = channel(1);
        let mut client = ClientInput::new(1, events, Held::default());
        for _ in 0..1000 {
            client.push(MouseMoveRelative { dx: 1, dy: -2 }).await.unwrap();
        }
        assert_eq!(drain(&mut seen), [MouseMoveRelative { dx: 1, dy: -2 }]);
        client.try_flush();
        assert_eq!(drain(&mut seen), [MouseMoveRelative { dx: 999, dy: -1998 }]);

        // A click comes after all motion before it.
        let clicks = tokio::spawn(async move {
            for n in 0..100 {
                client.push(MouseMoveAbsolute { x: n as f32, y: 0.0 }).await.unwrap();
            }
            client.push(MouseWheel { dx: 0, dy: 1 }).await.unwrap();
            client.push(left(true)).await.unwrap();
        });
        let mut all = Vec::new();
        while let Some(HostEvent::Input(input)) = seen.recv().await {
            all.push(input);
        }
        clicks.await.unwrap();
        assert_eq!(
            all[all.len() - 3..],
            [
                MouseMoveAbsolute { x: 99.0, y: 0.0 },
                MouseWheel { dx: 0, dy: 1 },
                left(true),
            ]
        );
    }

    #[test]
    fn stopping_the_host_releases_each_key_once() {
        let held = Held::default();
        for client in [1, 2] {
            held.update(client, Control::Key(0xE0), true, || {});
        }
        held.update(2, Control::Button(MouseButton::Left), true, || {});
        let mut due = held.release_all();
        due.sort_by_key(|event| matches!(event, Key { .. }));
        assert_eq!(due, [left(false), key(0xE0, false)]);
        assert!(held.release_all().is_empty());
    }
}
