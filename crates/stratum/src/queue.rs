//! A small unbounded queue, many senders and one receiver, in place of
//! `std::sync::mpsc::channel` on the firmware's stratum threads.
//!
//! std's channel keeps its head and tail in `CachePadded`, which is
//! `align(64)`. The esp Rust compiler builds a function with such a local
//! on the stack with a prologue that moves the stack pointer up to the
//! alignment by a plain `add a1, a1, aX` right after `entry`, not with
//! `movsp`. Under the windowed ABI the caller's base save area does not
//! move along: an interrupt between `entry` and that `add` spills the
//! caller's registers to the old place, and the frame later reads its
//! caller's link from the new one, which on a fresh stack is the FreeRTOS
//! fill 0xa5a5a5a5. A v0.1.51 core dump (2026-12-02) showed exactly that:
//! a double exception at 0xa5a5a585 in the "sv2" thread at its start; the
//! "stratum" thread's boot panic on 2026-11-19 fits the same picture.
//! `stratum::run` and `session_v2`, which built a channel inline, were
//! the only functions with that prologue. This queue holds a `Mutex` and a
//! `Condvar` and nothing aligned beyond a word.
//!
//! Semantics as std's for what the firmware uses: [`Sender::send`] fails
//! (handing the value back) once the receiver is gone; [`Receiver::recv`]
//! waits for a value and fails once every sender is gone and the queue
//! is empty.

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

struct State<T> {
    items: VecDeque<T>,
    senders: usize,
    receiver: bool,
}

struct Shared<T> {
    state: Mutex<State<T>>,
    ready: Condvar,
}

impl<T> Shared<T> {
    fn lock(&self) -> MutexGuard<'_, State<T>> {
        // A panic while holding the lock leaves plain data behind: go on.
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// The sending half; clone it for more senders.
pub struct Sender<T>(Arc<Shared<T>>);

/// The receiving half.
pub struct Receiver<T>(Arc<Shared<T>>);

/// Every sender is gone and nothing is left to receive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Disconnected;

/// A new empty queue.
pub fn queue<T>() -> (Sender<T>, Receiver<T>) {
    let shared = Arc::new(Shared {
        state: Mutex::new(State {
            items: VecDeque::new(),
            senders: 1,
            receiver: true,
        }),
        ready: Condvar::new(),
    });
    (Sender(Arc::clone(&shared)), Receiver(shared))
}

impl<T> Sender<T> {
    /// Queue `value`; `Err(value)` once the receiver is gone.
    pub fn send(&self, value: T) -> Result<(), T> {
        let mut s = self.0.lock();
        if !s.receiver {
            return Err(value);
        }
        s.items.push_back(value);
        drop(s);
        self.0.ready.notify_one();
        Ok(())
    }
}

impl<T> Clone for Sender<T> {
    fn clone(&self) -> Self {
        self.0.lock().senders += 1;
        Sender(Arc::clone(&self.0))
    }
}

impl<T> Drop for Sender<T> {
    fn drop(&mut self) {
        let mut s = self.0.lock();
        s.senders -= 1;
        let last = s.senders == 0;
        drop(s);
        if last {
            self.0.ready.notify_all();
        }
    }
}

impl<T> Receiver<T> {
    /// The next value, waiting for one; `Err` once every sender is gone
    /// and the queue is empty.
    pub fn recv(&self) -> Result<T, Disconnected> {
        let mut s = self.0.lock();
        loop {
            if let Some(v) = s.items.pop_front() {
                return Ok(v);
            }
            if s.senders == 0 {
                return Err(Disconnected);
            }
            s = self.0.ready.wait(s).unwrap_or_else(|e| e.into_inner());
        }
    }
}

impl<T> Drop for Receiver<T> {
    fn drop(&mut self) {
        let mut s = self.0.lock();
        s.receiver = false;
        // Drop what nobody will read now, not when the last sender goes.
        let items = std::mem::take(&mut s.items);
        drop(s);
        drop(items);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;
    use std::time::Duration;

    #[test]
    fn values_come_out_in_order() {
        let (tx, rx) = queue();
        for i in 0..5 {
            tx.send(i).unwrap();
        }
        for i in 0..5 {
            assert_eq!(rx.recv(), Ok(i));
        }
    }

    #[test]
    fn recv_drains_then_fails_after_the_last_sender() {
        let (tx, rx) = queue();
        let tx2 = tx.clone();
        tx.send(1).unwrap();
        drop(tx);
        tx2.send(2).unwrap();
        drop(tx2);
        assert_eq!(rx.recv(), Ok(1));
        assert_eq!(rx.recv(), Ok(2));
        assert_eq!(rx.recv(), Err(Disconnected));
    }

    #[test]
    fn send_hands_the_value_back_without_a_receiver() {
        let (tx, rx) = queue();
        drop(rx);
        assert_eq!(tx.send(7), Err(7));
    }

    #[test]
    fn a_waiting_recv_wakes_for_a_value_and_for_the_last_drop() {
        let (tx, rx) = queue::<u32>();
        let t = thread::spawn(move || {
            let first = rx.recv();
            let second = rx.recv();
            (first, second)
        });
        thread::sleep(Duration::from_millis(20));
        tx.send(3).unwrap();
        thread::sleep(Duration::from_millis(20));
        drop(tx);
        assert_eq!(t.join().unwrap(), (Ok(3), Err(Disconnected)));
    }

    #[test]
    fn the_queue_has_no_over_aligned_part() {
        // The point of this type: nothing in it asks for more than the
        // platform's word alignment (std's channel asks for 64).
        assert!(std::mem::align_of::<Shared<u64>>() <= 8);
        assert!(std::mem::align_of::<Sender<u64>>() <= 8);
    }
}
