use std::collections::VecDeque;
use std::time::Instant;

pub(super) struct Packet {
    pub time: Instant,
    pub data: Vec<u8>,
}

pub(super) struct Timeline {
    pub origin: Instant,
    pub rate: u32,
    pub frame_bytes: usize,
    pub position: i64,
    pub pending: VecDeque<Packet>,
}

impl Timeline {
    pub fn render(&mut self, output: &mut [u8]) {
        output.fill(0);
        let end = self.position + (output.len() / self.frame_bytes) as i64;
        while let Some(packet) = self.pending.front() {
            let time = if packet.time >= self.origin {
                packet.time.duration_since(self.origin).as_secs_f64()
            } else {
                -self.origin.duration_since(packet.time).as_secs_f64()
            };
            let start = (time * f64::from(self.rate)).round() as i64;
            if start >= end {
                break;
            }
            let packet_end = start + (packet.data.len() / self.frame_bytes) as i64;
            let from = self.position.max(start);
            let to = end.min(packet_end);
            if from < to {
                let input = (from - start) as usize * self.frame_bytes;
                let output_at = (from - self.position) as usize * self.frame_bytes;
                let len = (to - from) as usize * self.frame_bytes;
                output[output_at..output_at + len]
                    .copy_from_slice(&packet.data[input..input + len]);
            }
            if packet_end > end {
                break;
            }
            self.pending.pop_front();
        }
        self.position = end;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn aligns_packets_and_pads_gaps_without_shifting_audio() {
        let origin = Instant::now();
        let mut timeline = Timeline {
            origin,
            rate: 1000,
            frame_bytes: 2,
            position: 0,
            pending: VecDeque::from([
                Packet {
                    time: origin - Duration::from_millis(1),
                    data: vec![1, 1, 2, 2],
                },
                Packet {
                    time: origin + Duration::from_millis(3),
                    data: vec![3, 3, 4, 4, 5, 5],
                },
            ]),
        };
        let mut block = [0; 8];
        timeline.render(&mut block);
        assert_eq!(block, [2, 2, 0, 0, 0, 0, 3, 3]);
        timeline.render(&mut block);
        assert_eq!(block, [4, 4, 5, 5, 0, 0, 0, 0]);
        assert!(timeline.pending.is_empty());
    }
}
