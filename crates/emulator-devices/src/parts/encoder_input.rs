//! A command dial's queue of Gray-code phase changes, filled by the session and drained by
//! the encoder model at their declared edge times.
//!
//! Edge requests continue from the last queued phase, even after the queue drains.
//! Full-cycle requests remain four edges per cycle. The single shared queue allocation
//! carries its final phase independently of the encoder model's current physical phase.
use parking_lot::Mutex;
use std::collections::VecDeque;
use std::sync::Arc;

pub struct EncoderQueue {
    pub events: VecDeque<(u64, u8)>,
    pub final_phase: u8,
}

#[derive(Clone)]
pub struct EncoderInput {
    pub events: Arc<Mutex<EncoderQueue>>,
    pub phase_ticks: u64,
    pub rest_phase: u8,
}
impl EncoderInput {
    pub fn admit_cycles(&self, now: u64, cycles: i32) -> Result<(), String> {
        self.admit_edges(now, Self::cycle_edges(cycles)?)
    }
    fn cycle_edges(cycles: i32) -> Result<i32, String> {
        cycles
            .checked_mul(4)
            .ok_or_else(|| "encoder cycle request exceeds the signal queue bound".into())
    }
    pub fn admit_edges(&self, now: u64, edges: i32) -> Result<(), String> {
        self.validate_edges(now, edges, &self.events.lock().events)
            .map(|_| ())
    }
    fn validate_edges(
        &self,
        now: u64,
        edges: i32,
        events: &VecDeque<(u64, u8)>,
    ) -> Result<usize, String> {
        if edges.unsigned_abs() > 1536 {
            return Err("encoder edge request exceeds the signal queue bound".into());
        }
        let edges = edges.unsigned_abs() as usize;
        if events.len() + edges > 4096 {
            return Err("encoder signal queue is full".into());
        }
        events
            .back()
            .map_or(now, |e| e.0)
            .checked_add(
                self.phase_ticks
                    .checked_mul(edges as u64)
                    .ok_or("encoder deadline overflow")?,
            )
            .ok_or("encoder deadline overflow")?;
        Ok(edges)
    }
    pub fn queue_cycles(&self, now: u64, cycles: i32) -> Result<(), String> {
        self.queue_edges(now, Self::cycle_edges(cycles)?)
    }
    pub fn queue_edges(&self, now: u64, edges: i32) -> Result<(), String> {
        let mut queue = self.events.lock();
        let count = self.validate_edges(now, edges, &queue.events)?;
        let mut at = queue.events.back().map_or(now, |e| e.0);
        let order = [0, 1, 3, 2];
        let mut index = order.iter().position(|p| *p == queue.final_phase).unwrap();
        let direction = if edges >= 0 { 1 } else { 3 };
        for _ in 0..count {
            index = (index + direction) % 4;
            let phase = order[index];
            at += self.phase_ticks;
            queue.events.push_back((at, phase));
            queue.final_phase = phase;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(rest_phase: u8) -> EncoderInput {
        EncoderInput {
            events: Arc::new(Mutex::new(EncoderQueue {
                events: VecDeque::new(),
                final_phase: rest_phase,
            })),
            phase_ticks: 10,
            rest_phase,
        }
    }

    #[test]
    fn one_click_from_the_declared_rest_phase_is_one_step_each_way() {
        // Rest phase 3 (both pads high). One detent forward lands on phase 2,
        // one detent back on phase 1: each is a single-pad change from rest.
        let forward = input(3);
        forward.queue_edges(0, 1).unwrap();
        assert_eq!(
            forward
                .events
                .lock()
                .events
                .iter()
                .copied()
                .collect::<Vec<_>>(),
            vec![(10, 2)]
        );

        let reverse = input(3);
        reverse.queue_edges(0, -1).unwrap();
        assert_eq!(
            reverse
                .events
                .lock()
                .events
                .iter()
                .copied()
                .collect::<Vec<_>>(),
            vec![(10, 1)]
        );
    }

    #[test]
    fn a_full_cycle_each_way_returns_to_the_declared_rest_phase() {
        let input = input(3);
        input.queue_edges(0, 4).unwrap();
        input.queue_edges(0, -4).unwrap();
        let queue = input.events.lock();
        assert_eq!(
            queue.events.iter().copied().collect::<Vec<_>>(),
            [
                (10, 2),
                (20, 0),
                (30, 1),
                (40, 3),
                (50, 1),
                (60, 0),
                (70, 2),
                (80, 3)
            ]
        );
        assert_eq!(queue.final_phase, 3);
    }
}
