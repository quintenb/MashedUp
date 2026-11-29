//! Sample-accurate Master Clock and Quantized Clip / Scene Launch Scheduler.

use crate::types::{DeckId, QuantizeMode, StemType};

/// Master musical transport clock running directly on the audio thread.
#[derive(Debug, Clone)]
pub struct MasterClock {
    pub bpm: f64,
    pub sample_rate: f64,
    pub playing: bool,
    /// Continuous beat position since transport start (4.0 beats = 1 bar).
    pub beat_pos: f64,
}

impl MasterClock {
    pub fn new(bpm: f64, sample_rate: f64) -> Self {
        Self {
            bpm: bpm.clamp(40.0, 240.0),
            sample_rate: sample_rate.max(8000.0),
            playing: true,
            beat_pos: 0.0,
        }
    }

    pub fn set_bpm(&mut self, bpm: f64) {
        self.bpm = bpm.clamp(40.0, 240.0);
    }

    pub fn set_sample_rate(&mut self, sr: f64) {
        self.sample_rate = sr.max(8000.0);
    }

    /// Advance the clock by `frames` audio samples. Returns `(prev_beat, new_beat)`.
    #[inline]
    pub fn advance(&mut self, frames: usize) -> (f64, f64) {
        let prev = self.beat_pos;
        if self.playing {
            let beats_per_sample = (self.bpm / 60.0) / self.sample_rate;
            self.beat_pos += beats_per_sample * frames as f64;
        }
        (prev, self.beat_pos)
    }

    /// Beat phase inside the current beat (`0.0..1.0`).
    #[inline]
    pub fn beat_phase(&self) -> f32 {
        (self.beat_pos.fract()) as f32
    }

    /// Bar phase inside the current 4-beat bar (`0.0..1.0`).
    #[inline]
    pub fn bar_phase(&self) -> f32 {
        ((self.beat_pos % 4.0) / 4.0) as f32
    }

    /// Current beat index inside the 4/4 bar (`0, 1, 2, 3`).
    #[inline]
    pub fn beat_in_bar(&self) -> u8 {
        ((self.beat_pos.floor() as u64) % 4) as u8
    }

    /// Total elapsed 4/4 bars.
    #[inline]
    pub fn bar_count(&self) -> u64 {
        (self.beat_pos / 4.0).floor() as u64
    }

    /// Compute the next quantized beat target for launching a clip or scene.
    pub fn next_quantized_beat(&self, mode: QuantizeMode) -> f64 {
        let grid = mode.beats();
        if grid <= 0.0 || !self.playing {
            return self.beat_pos;
        }
        // Small epsilon so pressing right after a beat snaps to the next boundary,
        // while pressing within 1ms of a boundary doesn't skip a whole bar.
        let eps = 0.015;
        let next_step = ((self.beat_pos + eps) / grid).ceil();
        next_step * grid
    }
}

/// Action scheduled for a future quantized beat boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuantizedAction {
    TriggerSlot {
        deck: DeckId,
        stem: StemType,
        slot: usize,
    },
    StopColumn {
        deck: DeckId,
        stem: StemType,
    },
}

#[derive(Debug, Clone, Copy)]
struct PendingEvent {
    target_beat: f64,
    action: QuantizedAction,
}

/// Fixed-capacity zero-allocation quantizer queue for real-time audio callbacks.
#[derive(Debug, Clone)]
pub struct QuantizerQueue {
    events: Vec<PendingEvent>,
}

impl QuantizerQueue {
    pub fn with_capacity(cap: usize) -> Self {
        Self {
            events: Vec::with_capacity(cap),
        }
    }

    /// Schedule an action for `(deck, stem)`, replacing any previously queued action on that same column.
    pub fn schedule(&mut self, target_beat: f64, action: QuantizedAction) {
        let (deck, stem) = match action {
            QuantizedAction::TriggerSlot { deck, stem, .. }
            | QuantizedAction::StopColumn { deck, stem } => (deck, stem),
        };
        // Replace existing pending event for the same column without allocating
        for ev in &mut self.events {
            let (d, s) = match ev.action {
                QuantizedAction::TriggerSlot { deck, stem, .. }
                | QuantizedAction::StopColumn { deck, stem } => (deck, stem),
            };
            if d == deck && s == stem {
                ev.target_beat = target_beat;
                ev.action = action;
                return;
            }
        }
        if self.events.len() < self.events.capacity() {
            self.events.push(PendingEvent {
                target_beat,
                action,
            });
        }
    }

    /// Return the currently queued slot index (if any) for `(deck, stem)`.
    pub fn queued_slot(&self, deck: DeckId, stem: StemType) -> Option<usize> {
        for ev in &self.events {
            if let QuantizedAction::TriggerSlot {
                deck: d,
                stem: s,
                slot,
            } = ev.action
            {
                if d == deck && s == stem {
                    return Some(slot);
                }
            }
        }
        None
    }

    /// Clear any pending trigger for `(deck, stem)`.
    pub fn clear_column(&mut self, deck: DeckId, stem: StemType) {
        self.events.retain(|ev| {
            let (d, s) = match ev.action {
                QuantizedAction::TriggerSlot { deck, stem, .. }
                | QuantizedAction::StopColumn { deck, stem } => (deck, stem),
            };
            !(d == deck && s == stem)
        });
    }

    /// Pop all due actions at `current_beat` into `out` (zero-allocation when `out` has capacity).
    pub fn drain_due(&mut self, current_beat: f64, out: &mut Vec<QuantizedAction>) {
        out.clear();
        let mut i = 0;
        while i < self.events.len() {
            if self.events[i].target_beat <= current_beat + 1e-6 {
                out.push(self.events[i].action);
                self.events.swap_remove(i);
            } else {
                i += 1;
            }
        }
    }

    /// Pop all due actions along with their scheduled `target_beat` for sample-accurate sub-block launches.
    pub fn drain_due_with_targets(
        &mut self,
        current_beat: f64,
        out: &mut Vec<(f64, QuantizedAction)>,
    ) {
        out.clear();
        let mut i = 0;
        while i < self.events.len() {
            if self.events[i].target_beat <= current_beat + 1e-6 {
                out.push((self.events[i].target_beat, self.events[i].action));
                self.events.swap_remove(i);
            } else {
                i += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quantize_targets_align_to_grid() {
        let mut clock = MasterClock::new(120.0, 44100.0);
        clock.beat_pos = 1.25;
        assert!((clock.next_quantized_beat(QuantizeMode::Off) - 1.25).abs() < 1e-6);
        assert!((clock.next_quantized_beat(QuantizeMode::Beat1) - 2.0).abs() < 1e-6);
        assert!((clock.next_quantized_beat(QuantizeMode::Bar1) - 4.0).abs() < 1e-6);
        assert!((clock.next_quantized_beat(QuantizeMode::Bar4) - 16.0).abs() < 1e-6);
        assert!((clock.next_quantized_beat(QuantizeMode::Phrase) - 32.0).abs() < 1e-6);
    }

    #[test]
    fn quantize_mode_next_walks_all_options() {
        let mut mode = QuantizeMode::Off;
        let mut visited = Vec::new();
        for _ in 0..QuantizeMode::ALL.len() {
            visited.push(mode);
            mode = mode.next();
        }
        assert_eq!(visited, QuantizeMode::ALL);
        assert_eq!(mode, QuantizeMode::Off);
    }

    #[test]
    fn queue_replaces_same_column_and_fires_on_boundary() {
        let mut q = QuantizerQueue::with_capacity(32);
        q.schedule(
            4.0,
            QuantizedAction::TriggerSlot {
                deck: DeckId::A,
                stem: StemType::Drums,
                slot: 1,
            },
        );
        // Re-clicking another pad in the same column replaces slot 1 with slot 3
        q.schedule(
            4.0,
            QuantizedAction::TriggerSlot {
                deck: DeckId::A,
                stem: StemType::Drums,
                slot: 3,
            },
        );
        assert_eq!(q.queued_slot(DeckId::A, StemType::Drums), Some(3));

        let mut fired = Vec::with_capacity(16);
        q.drain_due(3.9, &mut fired);
        assert!(fired.is_empty());

        q.drain_due(4.0, &mut fired);
        assert_eq!(fired.len(), 1);
        assert_eq!(
            fired[0],
            QuantizedAction::TriggerSlot {
                deck: DeckId::A,
                stem: StemType::Drums,
                slot: 3
            }
        );
        assert_eq!(q.queued_slot(DeckId::A, StemType::Drums), None);
    }
}
