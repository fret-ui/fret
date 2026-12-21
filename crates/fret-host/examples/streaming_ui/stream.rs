use std::{
    sync::{Arc, mpsc},
    thread,
};

use fret_compiler::{CompileOutput, StreamingCompiler};

use super::{Result, SOURCE, compiler};

pub struct Snapshot {
    pub end: usize,
    pub output: Option<Arc<CompileOutput>>,
}

pub struct NativeStream {
    sender: mpsc::Sender<usize>,
    receiver: mpsc::Receiver<std::result::Result<Snapshot, String>>,
    requested: usize,
    received: usize,
}

impl NativeStream {
    pub fn new() -> Result<Self> {
        let (sender, input) = mpsc::channel();
        let (output, receiver) = mpsc::channel();
        thread::Builder::new()
            .name("streaming-ui-compiler".into())
            .spawn(move || {
                if let Err(error) = compile(input, &output) {
                    let _ = output.send(Err(error));
                }
            })?;
        Ok(Self {
            sender,
            receiver,
            requested: 0,
            received: 0,
        })
    }

    pub fn push(&mut self, end: usize) -> Result<()> {
        self.sender.send(end)?;
        self.requested = end;
        Ok(())
    }

    pub fn pending(&self) -> bool {
        self.received < self.requested
    }

    pub fn take_latest(&mut self) -> Result<Option<Snapshot>> {
        let mut latest = None;
        loop {
            match self.receiver.try_recv() {
                Ok(Ok(snapshot)) => {
                    self.received = snapshot.end;
                    latest = Some(snapshot);
                }
                Ok(Err(error)) => return Err(error.into()),
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) if !self.pending() => break,
                Err(error) => return Err(error.into()),
            }
        }
        Ok(latest)
    }
}

pub fn snapshot(
    compiler: &mut StreamingCompiler<'_>,
    end: usize,
) -> std::result::Result<Snapshot, String> {
    let start = compiler.source().len();
    let outcome = compiler.push_chunk(&SOURCE[start..end]);
    let output = if end == SOURCE.len() {
        let strict = compiler.finish();
        if !strict.diagnostics.is_empty() || strict.fretb.is_none() {
            return Err(format!(
                "final stream diagnostics: {:?}",
                strict.diagnostics
            ));
        }
        Some(Arc::new(strict))
    } else {
        outcome.output
    };
    Ok(Snapshot { end, output })
}

fn compile(
    input: mpsc::Receiver<usize>,
    output: &mpsc::Sender<std::result::Result<Snapshot, String>>,
) -> std::result::Result<(), String> {
    let mut compiler = compiler().map_err(|error| error.to_string())?;
    while let Ok(mut end) = input.recv() {
        // Keep the token source at its requested cadence even if a compile spans several tokens.
        for received in input.try_iter() {
            end = received;
        }
        let update = snapshot(&mut compiler, end)?;
        if output.send(Ok(update)).is_err() || end == SOURCE.len() {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn background_compiler_coalesces_tokens_and_finishes_strictly() {
        let mut stream = NativeStream::new().unwrap();
        let boundaries = super::super::token_boundaries(SOURCE);
        let early = SOURCE.find("Look at the comfort margin").unwrap();
        let first = boundaries.partition_point(|&end| end < early);
        stream.push(boundaries[first]).unwrap();
        let receive = |stream: &NativeStream| {
            stream
                .receiver
                .recv_timeout(Duration::from_secs(10))
                .expect("background compilation must make progress without UI frames")
                .unwrap()
        };
        let preview = receive(&stream);
        assert_eq!(preview.end, boundaries[first]);
        assert!(
            preview
                .output
                .unwrap()
                .public_interface
                .as_ref()
                .unwrap()
                .mounts()
                .any(|(name, _)| name == "Relocation")
        );
        for &end in &boundaries[first + 1..] {
            stream.push(end).unwrap();
        }
        let mut final_update = preview.end;
        loop {
            let update = receive(&stream);
            assert!(update.end > final_update);
            final_update = update.end;
            if update.end == SOURCE.len() {
                let output = update.output.unwrap();
                assert!(output.fretb.is_some() && output.diagnostics.is_empty());
                break;
            }
        }
    }
}
