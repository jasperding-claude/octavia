//! One dedicated writer thread per instance serializes sequence allocation,
//! append, replay and GC without blocking scan or RPC tasks. Only offsets
//! remain resident after spill. Sync on roll, at one-second ticks and stop.
use super::*;
use octavia_config::Buffer;
use octavia_sdk::proto::{
    common,
    storage::{Batch, StoredSample},
};
use prost::Message;
use std::{
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom, Write},
    path::Path,
    sync::mpsc as sync,
};
use tokio::sync::oneshot;

#[derive(Clone, Default, Debug, serde::Serialize)]
pub struct StorageStats {
    pub memory_batches: usize,
    pub spilled_bytes: u64,
    pub segments: usize,
    pub cursor: u64,
    /// Latest batch sequence issued or recovered, excluding unused reservations.
    pub last_sequence: u64,
    pub dropped_samples: u64,
    pub dropped_batches: u64,
    pub pid: Option<u32>,
    pub rss_bytes: u64,
}
pub(super) enum Input {
    Samples(Vec<(StoredSample, bool)>),
    Event(common::Event),
    Next(oneshot::Sender<Batch>),
    Ack(u64),
    Offline,
    Stop,
}
pub(super) type Sender = sync::Sender<Input>;

pub(super) fn atomic(dir: &Path, name: &str, data: &[u8]) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(".{}.pending", name.trim_end_matches(".json")));
    let mut f = File::create(&tmp)?;
    f.write_all(data)?;
    f.sync_all()?;
    drop(f);
    fs::rename(tmp, dir.join(name))?;
    #[cfg(unix)]
    File::open(dir)?.sync_all()?;
    Ok(())
}
fn number(path: PathBuf) -> io::Result<u64> {
    match fs::read_to_string(path) {
        Ok(s) => s.trim().parse().map_err(io::Error::other),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(0),
        Err(e) => Err(e),
    }
}

struct Segment {
    path: PathBuf,
    size: u64,
    last: u64,
}
struct Record {
    seq: u64,
    offset: u64,
    len: u32,
    count: u64,
}
#[derive(Default)]
struct Pending {
    batch: Batch,
    low: Vec<bool>,
}
struct Wal {
    id: String,
    dir: PathBuf,
    sequences: PathBuf,
    config: Buffer,
    bus: Events,
    stats: StorageStats,
    segments: VecDeque<Segment>,
    disk: VecDeque<Record>,
    file: Option<File>,
    memory: VecDeque<(Instant, Pending)>,
    sequence: u64,
    reserved: u64,
    saved: u64,
}
fn decode(file: &mut File, remaining: u64) -> io::Result<(Batch, u32)> {
    let mut word = [0; 4];
    file.read_exact(&mut word)?;
    let len = u32::from_le_bytes(word);
    file.read_exact(&mut word)?;
    if len as u64 + 8 > remaining || len > 64 << 20 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "bad length"));
    }
    let mut data = vec![0; len as usize];
    file.read_exact(&mut data)?;
    if crc32fast::hash(&data) != u32::from_le_bytes(word) {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "crc"));
    }
    Ok((
        Batch::decode(&*data).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?,
        len + 8,
    ))
}
impl Wal {
    fn open(root: PathBuf, id: String, config: Buffer, bus: Events) -> io::Result<Self> {
        let dir = root.join("wal").join(&id);
        fs::create_dir_all(&dir)?;
        let saved = number(dir.join("cursor"))?;
        let sequences = root.join("sequences").join(&id);
        let reserved = number(sequences.join("high"))?;
        let mut w = Self {
            id,
            dir,
            sequences,
            config,
            bus,
            stats: StorageStats {
                cursor: saved,
                last_sequence: saved,
                ..Default::default()
            },
            segments: VecDeque::new(),
            disk: VecDeque::new(),
            file: None,
            memory: VecDeque::new(),
            sequence: reserved.max(saved),
            reserved,
            saved,
        };
        let mut paths = vec![];
        for entry in fs::read_dir(&w.dir)? {
            let path = entry?.path();
            if let Some(n) = path
                .file_name()
                .and_then(|s| s.to_str())
                .and_then(|s| s.strip_suffix(".seg"))
                .and_then(|s| s.parse::<u64>().ok())
            {
                paths.push((n, path))
            }
        }
        paths.sort();
        for (first, path) in paths {
            let mut file = fs::OpenOptions::new().read(true).write(true).open(&path)?;
            let size = file.metadata()?.len();
            let mut offset = 0;
            let mut last = first.saturating_sub(1);
            while offset < size {
                let (batch, len) = match decode(&mut file, size - offset) {
                    Ok(record) => record,
                    Err(e)
                        if matches!(
                            e.kind(),
                            io::ErrorKind::UnexpectedEof | io::ErrorKind::InvalidData
                        ) =>
                    {
                        w.event(
                            Severity::Warning,
                            serde_json::json!({"discarded_bytes":size-offset,"segment":first}),
                        );
                        file.set_len(offset)?;
                        break;
                    }
                    Err(e) => return Err(e),
                };
                last = batch.sequence;
                if last > saved {
                    w.disk.push_back(Record {
                        seq: last,
                        offset,
                        len,
                        count: batch.samples.len() as u64,
                    })
                }
                offset += u64::from(len);
            }
            drop(file);
            w.sequence = w.sequence.max(last);
            w.stats.last_sequence = w.stats.last_sequence.max(last);
            if offset == 0 || last <= saved {
                fs::remove_file(path)?;
                continue;
            }
            w.stats.spilled_bytes += offset;
            w.segments.push_back(Segment {
                path,
                size: offset,
                last,
            });
        }
        w.limit()?;
        w.reserve()?;
        Ok(w)
    }
    fn event(&self, severity: Severity, payload: serde_json::Value) {
        self.bus.publish(Event {
            id: Uuid::new_v4(),
            ts: now(),
            kind: EventKind::Buffer,
            source: self.id.clone(),
            severity,
            payload,
        })
    }
    fn reserve(&mut self) -> io::Result<()> {
        // Reserve ahead of publication, including the memory-only fast path.
        // An unclean restart skips any unused numbers in the reservation.
        if self.sequence >= self.reserved {
            self.reserved = self
                .sequence
                .checked_add(1 << 20)
                .ok_or_else(|| io::Error::other("sequence exhausted"))?;
            atomic(
                &self.sequences,
                "high",
                self.reserved.to_string().as_bytes(),
            )?;
        }
        Ok(())
    }
    fn enqueue(&mut self, mut pending: Pending, at: Instant) -> io::Result<()> {
        if pending.batch.samples.is_empty() && pending.batch.events.is_empty() {
            return Ok(());
        }
        self.reserve()?;
        self.sequence += 1;
        pending.batch.sequence = self.sequence;
        self.stats.last_sequence = self.sequence;
        self.memory.push_back((at, pending));
        Ok(())
    }
    fn front(&self) -> io::Result<Option<Batch>> {
        if let Some(r) = self.disk.front() {
            let mut file = File::open(&self.segments[0].path)?;
            file.seek(SeekFrom::Start(r.offset))?;
            return Ok(Some(decode(&mut file, r.len.into())?.0));
        }
        Ok(self.memory.front().map(|(_, p)| p.batch.clone()))
    }
    fn advance(&mut self, seq: u64) -> io::Result<()> {
        self.stats.cursor = self.stats.cursor.max(seq);
        while self
            .memory
            .front()
            .is_some_and(|(_, p)| p.batch.sequence <= seq)
        {
            self.memory.pop_front();
        }
        while self.disk.front().is_some_and(|r| r.seq <= seq) {
            self.disk.pop_front();
        }
        while self.segments.front().is_some_and(|s| s.last <= seq) {
            if self.segments.len() == 1 {
                self.file = None
            }
            if let Some(s) = self.segments.pop_front() {
                fs::remove_file(s.path)?;
                self.stats.spilled_bytes -= s.size;
            }
        }
        Ok(())
    }
    fn report(&mut self, first: u64, last: u64, samples: u64, batches: u64) {
        self.stats.dropped_samples += samples;
        self.stats.dropped_batches += batches;
        self.event(
            Severity::Major,
            serde_json::json!({
                "first_sequence":first, "last_sequence":last,
                "samples":samples, "batches":batches
            }),
        )
    }
    fn limit(&mut self) -> io::Result<()> {
        while self.stats.spilled_bytes > self.config.capacity_bytes {
            let Some(r) = self.disk.front() else { break };
            let first = r.seq;
            let last = self.segments[0].last;
            let (samples, batches) = self
                .disk
                .iter()
                .take_while(|r| r.seq <= last)
                .fold((0, 0), |(n, b), r| (n + r.count, b + 1));
            self.advance(last)?;
            self.report(first, last, samples, batches);
        }
        Ok(())
    }
    fn spill(&mut self, inflight: Option<u64>) -> io::Result<()> {
        let mut size = self.stats.spilled_bytes
            + self
                .memory
                .iter()
                .map(|(_, p)| 8 + p.batch.encoded_len() as u64)
                .sum::<u64>();
        let mut drops = vec![];
        for (_, p) in self.memory.iter_mut().rev() {
            if size <= self.config.capacity_bytes {
                break;
            }
            let seq = p.batch.sequence;
            if Some(seq) == inflight {
                continue;
            }
            let old = p.batch.encoded_len();
            let mut low = p.low.iter();
            let count = p.batch.samples.len();
            p.batch
                .samples
                .retain(|_| !low.next().copied().unwrap_or(false));
            let n = count - p.batch.samples.len();
            if n > 0 {
                let empty = p.batch.samples.is_empty() && p.batch.events.is_empty();
                size -= if empty {
                    old as u64 + 8
                } else {
                    (old - p.batch.encoded_len()) as u64
                };
                drops.push((seq, n as u64, u64::from(empty)));
            }
        }
        for (seq, n, b) in drops {
            self.report(seq, seq, n, b)
        }
        while let Some((_, p)) = self.memory.pop_front() {
            let b = p.batch;
            if b.samples.is_empty() && b.events.is_empty() {
                continue;
            }
            let data = b.encode_to_vec();
            let len = u32::try_from(data.len()).map_err(io::Error::other)?;
            let bytes = 8 + u64::from(len);
            if self
                .segments
                .back()
                .is_some_and(|s| s.size + bytes > self.config.segment_bytes)
            {
                if let Some(f) = self.file.take() {
                    f.sync_all()?
                }
            }
            if self.file.is_none() {
                let path = self.dir.join(format!("{}.seg", b.sequence));
                self.file = Some(File::create_new(&path)?);
                self.segments.push_back(Segment {
                    path,
                    size: 0,
                    last: b.sequence,
                });
            }
            let file = self
                .file
                .as_mut()
                .ok_or_else(|| io::Error::other("segment closed"))?;
            file.write_all(&len.to_le_bytes())?;
            file.write_all(&crc32fast::hash(&data).to_le_bytes())?;
            file.write_all(&data)?;
            let s = self
                .segments
                .back_mut()
                .ok_or_else(|| io::Error::other("missing segment"))?;
            self.disk.push_back(Record {
                seq: b.sequence,
                offset: s.size,
                len: len + 8,
                count: b.samples.len() as u64,
            });
            s.last = b.sequence;
            s.size += bytes;
            self.stats.spilled_bytes += bytes;
        }
        self.limit()
    }
    fn sync(&mut self) -> io::Result<()> {
        if let Some(f) = &self.file {
            f.sync_all()?
        }
        if self.saved != self.stats.cursor {
            self.saved = self.stats.cursor;
            atomic(&self.dir, "cursor", self.saved.to_string().as_bytes())?;
        }
        Ok(())
    }
    fn run(mut self, rx: sync::Receiver<Input>, stats: Arc<Mutex<StorageStats>>) -> io::Result<()> {
        let mut pending = Pending::default();
        let mut start = Instant::now();
        let mut synced = start;
        let mut next = None;
        let mut online = false;
        let mut inflight = None;
        let mut stopping = None;
        loop {
            match rx.recv_timeout(Duration::from_millis(10)) {
                Ok(Input::Samples(samples)) => {
                    for (sample, low) in samples {
                        pending.batch.samples.push(sample);
                        pending.low.push(low);
                        if pending.batch.samples.len() == 5000 {
                            self.enqueue(std::mem::take(&mut pending), start)?;
                            start = Instant::now();
                        }
                    }
                }
                Ok(Input::Event(e)) => pending.batch.events.push(e),
                Ok(Input::Next(tx)) => {
                    online = true;
                    next = Some(tx)
                }
                Ok(Input::Ack(seq)) => {
                    self.advance(seq)?;
                    inflight = None
                }
                Ok(Input::Offline) => {
                    online = false;
                    inflight = None;
                    next = None
                }
                Ok(Input::Stop) | Err(sync::RecvTimeoutError::Disconnected) => {
                    stopping.get_or_insert(Instant::now());
                }
                Err(sync::RecvTimeoutError::Timeout) => (),
            }
            // A capacity notice can itself displace a segment. Coalesce these
            // notices with the next input during an outage to avoid a feedback loop.
            let notices_only = !online
                && pending.batch.samples.is_empty()
                && pending.batch.events.iter().all(|e| {
                    e.kind == EventKind::Buffer as i32 && e.severity == Severity::Major as i32
                });
            if stopping.is_some()
                || (!notices_only
                    && (pending.batch.events.len() >= 5000
                        || start.elapsed() >= Duration::from_millis(190)))
            {
                self.enqueue(std::mem::take(&mut pending), start)?;
                start = Instant::now();
            }
            if let Some(at) = stopping {
                if !online
                    || at.elapsed() > Duration::from_secs(3)
                    || (self.memory.is_empty() && self.disk.is_empty())
                {
                    self.spill(None)?;
                    self.sync()?;
                    // Release unused numbers only after an orderly drain/spill.
                    atomic(
                        &self.sequences,
                        "high",
                        self.sequence.to_string().as_bytes(),
                    )?;
                    return Ok(());
                }
            }
            if !self.memory.is_empty()
                && (!online
                    || !self.disk.is_empty()
                    || self.memory[0].0.elapsed() >= self.config.spill_after.0)
            {
                self.spill(inflight)?;
            }
            if let Some(tx) = next.take() {
                if let Some(batch) = self.front()? {
                    inflight = Some(batch.sequence);
                    if tx.send(batch).is_err() {
                        online = false;
                        inflight = None
                    }
                } else {
                    next = Some(tx)
                }
            }
            if synced.elapsed() >= Duration::from_secs(1) {
                self.sync()?;
                synced = Instant::now()
            }
            self.stats.memory_batches = self.memory.len()
                + usize::from(
                    !pending.batch.samples.is_empty() || !pending.batch.events.is_empty(),
                );
            self.stats.segments = self.segments.len();
            *stats.lock() = self.stats.clone();
        }
    }
}

pub(super) struct Writer {
    pub tx: Sender,
    pub stats: Arc<Mutex<StorageStats>>,
    done: oneshot::Receiver<io::Result<()>>,
    bus: Events,
    id: String,
}
impl Drop for Writer {
    fn drop(&mut self) {
        self.bus.storage().outputs.remove(&self.id);
        let _ = self.tx.send(Input::Stop);
    }
}
impl Writer {
    pub async fn start(root: PathBuf, id: String, config: Buffer, bus: Events) -> io::Result<Self> {
        let (tx, rx) = sync::channel();
        let stats = Arc::default();
        let state = Arc::clone(&stats);
        let (ready, started) = oneshot::channel();
        let (finished, done) = oneshot::channel();
        let writer = Self {
            tx,
            stats,
            done,
            bus: bus.clone(),
            id: id.clone(),
        };
        // Register before recovery, so corruption notices are persisted too.
        bus.storage().outputs.insert(id.clone(), writer.tx.clone());
        std::thread::Builder::new()
            .name(format!("wal-{id}"))
            .spawn(move || {
                let w = match Wal::open(root, id, config, bus.clone()) {
                    Ok(w) => w,
                    Err(e) => {
                        let _ = ready.send(Err(e));
                        return;
                    }
                };
                if ready.send(Ok(())).is_err() {
                    return;
                }
                let result = w.run(rx, state);
                if let Err(e) = &result {
                    bus.warning(serde_json::json!({"wal":e.to_string()}))
                }
                let _ = finished.send(result);
            })?;
        started.await.map_err(io::Error::other)??;
        Ok(writer)
    }
    pub async fn stop(mut self) -> io::Result<()> {
        let _ = self.tx.send(Input::Stop);
        (&mut self.done).await.map_err(io::Error::other)?
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    fn item(low: bool) -> Pending {
        let mut p = Pending::default();
        for flag in [false, true].into_iter().take(if low { 2 } else { 1 }) {
            p.batch.samples.push(StoredSample {
                point_id: if flag {
                    "low".repeat(40)
                } else {
                    "high".repeat(10)
                },
                sample: Some(common::Sample::default()),
            });
            p.low.push(flag)
        }
        p
    }
    #[test]
    fn ac_m6_04_priority_then_oldest() {
        let tmp = tempfile::tempdir().unwrap();
        let bus = Events::new();
        let mut sub = bus.subscribe();
        let mut w = Wal::open(
            tmp.path().into(),
            "a".into(),
            Buffer {
                segment_bytes: 70,
                capacity_bytes: 140,
                ..Default::default()
            },
            bus,
        )
        .unwrap();
        for i in 1..=3 {
            w.enqueue(item(i == 2), Instant::now()).unwrap();
            w.spill(None).unwrap();
            assert!(w.stats.spilled_bytes <= 140);
            if i == 2 {
                assert_eq!(w.stats.dropped_samples, 1);
                assert_eq!(w.stats.cursor, 0);
            }
        }
        assert_eq!(w.stats.cursor, 1);
        assert_eq!(w.stats.dropped_batches, 1);
        assert_eq!(w.stats.dropped_samples, 2);
        let first = w.front().unwrap().unwrap();
        assert_eq!(first.sequence, 2);
        assert_eq!(first.samples.len(), 1);
        assert!(first.samples[0].point_id.starts_with("high"));
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        for (seq, count) in [(2, 0), (1, 1)] {
            let e = rt.block_on(async {
                timeout(Duration::from_secs(1), sub.recv())
                    .await
                    .unwrap()
                    .unwrap()
            });
            assert_eq!((e.kind, e.severity), (EventKind::Buffer, Severity::Major));
            assert_eq!(
                e.payload,
                serde_json::json!({"first_sequence":seq,"last_sequence":seq,"samples":1,"batches":count})
            );
        }
    }
    #[test]
    fn crc_and_tail_skip_to_next_segment() {
        let tmp = tempfile::tempdir().unwrap();
        let bus = Events::new();
        let mut sub = bus.subscribe();
        let open = || {
            Wal::open(
                tmp.path().into(),
                "a".into(),
                Buffer {
                    segment_bytes: 1,
                    ..Default::default()
                },
                bus.clone(),
            )
            .unwrap()
        };
        let mut w = open();
        for _ in 0..4 {
            w.enqueue(item(false), Instant::now()).unwrap()
        }
        w.spill(None).unwrap();
        w.sync().unwrap();
        let path = w.dir.clone();
        drop(w);
        let file = path.join("2.seg");
        let mut data = fs::read(&file).unwrap();
        data[4] ^= 1;
        fs::write(file, &data).unwrap();
        fs::write(path.join("3.seg"), [0, 1, 2]).unwrap();
        let mut w = open();
        assert_eq!(w.stats.last_sequence, 4);
        assert_eq!(w.front().unwrap().unwrap().sequence, 1);
        w.advance(1).unwrap();
        assert_eq!(w.front().unwrap().unwrap().sequence, 4);
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        for n in [data.len(), 3] {
            let e = rt.block_on(async {
                timeout(Duration::from_secs(1), sub.recv())
                    .await
                    .unwrap()
                    .unwrap()
            });
            assert_eq!(e.severity, Severity::Warning);
            assert_eq!(e.payload["discarded_bytes"], n)
        }
    }
    #[tokio::test]
    async fn healthy_then_lagging() {
        let tmp = tempfile::tempdir().unwrap();
        let writer = Writer::start(
            tmp.path().into(),
            "db".into(),
            Buffer {
                spill_after: octavia_config::Period(Duration::from_millis(500)),
                ..Default::default()
            },
            Events::new(),
        )
        .await
        .unwrap();
        let (tx, rx) = oneshot::channel();
        writer.tx.send(Input::Next(tx)).unwrap();
        writer
            .tx
            .send(Input::Samples(vec![(StoredSample::default(), false)]))
            .unwrap();
        let b = rx.await.unwrap();
        assert_eq!(writer.stats.lock().spilled_bytes, 0);
        timeout(Duration::from_secs(3), async {
            while writer.stats.lock().segments == 0 {
                tokio::time::sleep(Duration::from_millis(50)).await
            }
        })
        .await
        .unwrap();
        {
            let stats = writer.stats.lock();
            assert_eq!(stats.last_sequence, b.sequence);
            assert_eq!(stats.cursor, 0);
        }
        writer.tx.send(Input::Ack(b.sequence)).unwrap();
        writer.stop().await.unwrap();
        assert_eq!(
            tokio::fs::read_to_string(tmp.path().join("wal/db/cursor"))
                .await
                .unwrap(),
            "1"
        );
    }
}
