use super::{FrameBoundary, QueueWriter, StereoFrame};
use crossbeam_channel::{bounded, Receiver, Sender, TryRecvError};
use std::thread;

enum Control {
    Pause(Sender<FrameBoundary>),
    Resume,
}

/// 一個輸出世代對應一個工作者。工作者獨占來源與 SPSC 寫入權。
pub struct SourceWorker {
    controls: Sender<Control>,
}

impl SourceWorker {
    pub fn spawn(
        mut source: impl Iterator<Item = StereoFrame> + Send + 'static,
        mut writer: QueueWriter,
        space: Receiver<()>,
        ended: Sender<FrameBoundary>,
    ) -> std::io::Result<Self> {
        let (controls, inbox) = bounded(4);
        thread::Builder::new().name("audio-producer".into()).spawn(move || {
            let mut paused = true;
            let mut source_frames = 0u64;
            let mut eof = false;
            loop {
                let command = if paused || eof || writer.slots() == 0 {
                    crossbeam_channel::select_biased! {
                        recv(inbox) -> command => match command {
                            Ok(command) => Some(command),
                            Err(_) => break,
                        },
                        recv(if paused || eof { crossbeam_channel::never() } else { space.clone() }) -> _ => None,
                    }
                } else {
                    match inbox.try_recv() {
                        Ok(command) => Some(command),
                        Err(TryRecvError::Disconnected) => break,
                        Err(TryRecvError::Empty) => None,
                    }
                };
                match command {
                    Some(Control::Pause(acknowledge)) => {
                        paused = true;
                        let _ = acknowledge.try_send(writer.pause_at_boundary(Some(source_frames)));
                    }
                    Some(Control::Resume) => {
                        paused = false;
                        writer.signal.expect_audio(!eof);
                    }
                    None if !paused && !eof && writer.slots() > 0 => {
                        match source.next() {
                            Some(frame) => {
                                // 消費者只會增加剩餘空間。此工作者是唯一寫入者。
                                if writer.push(frame) {
                                    source_frames += 1;
                                }
                            }
                            None => {
                                eof = true;
                                let _ = ended.try_send(writer.pause_at_boundary(Some(source_frames)));
                            }
                        }
                    }
                    None => {}
                }
            }
            writer.pause_at_boundary(Some(source_frames));
        })?;
        Ok(Self { controls })
    }

    pub fn pause_at_boundary(&self) -> Result<Receiver<FrameBoundary>, super::Fault> {
        let (reply, response) = bounded(1);
        self.send(Control::Pause(reply))?;
        Ok(response)
    }

    pub fn resume(&self) -> Result<(), super::Fault> {
        self.send(Control::Resume)
    }

    fn send(&self, control: Control) -> Result<(), super::Fault> {
        self.controls
            .try_send(control)
            .map_err(|_| super::Fault::new(super::FaultKind::BackendUnavailable))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::output_backend::frame_queue;
    use std::time::Duration;

    #[test]
    fn pause_ack_on_full_queue_does_not_consume_more_frames() {
        let (notify, _) = bounded(1);
        let (space, space_rx) = bounded(1);
        let (writer, mut reader, _) = frame_queue(1, 17, notify, space);
        let (end, eof) = bounded(1);
        let worker =
            SourceWorker::spawn([[0.1, 0.2], [0.3, 0.4]].into_iter(), writer, space_rx, end)
                .unwrap();
        let initial = worker
            .pause_at_boundary()
            .unwrap()
            .recv_timeout(Duration::from_secs(1))
            .unwrap();
        assert_eq!(initial.queued, 0);
        worker.resume().unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(1);
        while reader.ring.slots() == 0 {
            assert!(std::time::Instant::now() < deadline);
            thread::yield_now();
        }
        let paused = worker
            .pause_at_boundary()
            .unwrap()
            .recv_timeout(Duration::from_secs(1))
            .unwrap();
        assert_eq!(
            (paused.generation, paused.source_frame, paused.queued),
            (17, Some(1), 1)
        );
        assert_eq!(reader.pop(), Some([0.1, 0.2]));
        reader.finish_batch(false);
        assert_eq!(reader.pop(), None);
        worker.resume().unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(1);
        loop {
            if let Some(frame) = reader.pop() {
                assert_eq!(frame, [0.3, 0.4]);
                reader.finish_batch(false);
                break;
            }
            assert!(std::time::Instant::now() < deadline);
            thread::yield_now();
        }
        assert_eq!(eof.recv_timeout(Duration::from_secs(1)).unwrap().queued, 2);
    }
}
