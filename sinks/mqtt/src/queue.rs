use anyhow::{ensure, Result};
use std::{
    collections::VecDeque,
    fs::{self, File},
    io::{Read, Seek, SeekFrom, Write},
    path::PathBuf,
};
pub struct Message {
    pub topic: String,
    pub payload: Vec<u8>,
    pub qos: u8,
    pub retain: bool,
}
impl Message {
    fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        let n = u16::try_from(self.topic.len())?;
        ensure!(
            n > 0 && !self.topic.contains(['#', '+', '\0']),
            "invalid topic"
        );
        let start = out.len();
        out.extend([0; 8]);
        out.extend(n.to_le_bytes());
        out.extend(self.topic.as_bytes());
        out.extend(&self.payload);
        out.extend([self.qos, self.retain as u8]);
        let body = &out[start + 8..];
        let len = u32::try_from(body.len())?;
        let crc = crc32fast::hash(body);
        out[start..start + 4].copy_from_slice(&len.to_le_bytes());
        out[start + 4..start + 8].copy_from_slice(&crc.to_le_bytes());
        Ok(())
    }
}
type Cursor = (u64, u64);
struct Segment {
    id: u64,
    offset: u64,
    sizes: VecDeque<u64>,
}
// A segment is one atomically published RPC batch. Its filename stores
// the byte offset of the first unread record. Only live bytes count
// towards capacity, and the last ACK unlinks the entire segment.
pub struct Queue {
    _lock: File,
    dir: PathBuf,
    limit: u64,
    next: u64,
    segments: VecDeque<Segment>,
    pub bytes: u64,
    pub entries: u64,
    pub dropped: u64,
}
fn read_record(f: &mut File) -> Result<Vec<u8>> {
    let mut b = [0; 4];
    f.read_exact(&mut b)?;
    let len = u32::from_le_bytes(b) as usize;
    ensure!((5..=128 << 20).contains(&len), "bad record size");
    f.read_exact(&mut b)?;
    let mut body = vec![0; len];
    f.read_exact(&mut body)?;
    ensure!(
        crc32fast::hash(&body) == u32::from_le_bytes(b),
        "queue CRC mismatch"
    );
    Ok(body)
}
impl Queue {
    fn path(&self, id: u64, offset: u64) -> PathBuf {
        self.dir.join(format!("{id:020}-{offset}.seg"))
    }
    pub fn open(dir: PathBuf, limit: u64) -> Result<Self> {
        fs::create_dir_all(&dir)?;
        let lock = File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(dir.join("queue.lock"))?;
        lock.try_lock()?;
        let mut q = Self {
            _lock: lock,
            dir,
            limit,
            next: 0,
            segments: VecDeque::new(),
            bytes: 0,
            entries: 0,
            dropped: 0,
        };
        let mut paths = fs::read_dir(&q.dir)?
            .map(|e| e.map(|x| x.path()))
            .collect::<std::io::Result<Vec<_>>>()?;
        paths.sort();
        for path in paths {
            if path.extension().is_none_or(|e| e != "seg") {
                continue;
            }
            let (id, offset) = path
                .file_stem()
                .and_then(|s| s.to_str())
                .and_then(|s| s.split_once('-'))
                .ok_or_else(|| anyhow::anyhow!("bad segment name"))?;
            let (id, offset) = (id.parse()?, offset.parse()?);
            let mut f = File::open(path)?;
            let end = f.metadata()?.len();
            ensure!(offset < end);
            f.seek(SeekFrom::Start(offset))?;
            let mut sizes = VecDeque::new();
            while f.stream_position()? < end {
                sizes.push_back(read_record(&mut f)?.len() as u64 + 8)
            }
            q.add(id, offset, sizes);
        }
        q.trim()?;
        Ok(q)
    }
    fn add(&mut self, id: u64, offset: u64, sizes: VecDeque<u64>) {
        self.next = id + 1;
        self.bytes += sizes.iter().sum::<u64>();
        self.entries += sizes.len() as u64;
        self.segments.push_back(Segment { id, offset, sizes })
    }
    pub fn append(&mut self, messages: Vec<Message>) -> Result<()> {
        if messages.is_empty() {
            return Ok(());
        }
        let mut data = vec![];
        let mut sizes = VecDeque::new();
        for m in messages {
            let start = data.len();
            m.encode(&mut data)?;
            sizes.push_back((data.len() - start) as u64)
        }
        let tmp = self.dir.join("pending.tmp");
        let mut f = File::create(&tmp)?;
        f.write_all(&data)?;
        f.sync_all()?;
        drop(f);
        fs::rename(tmp, self.path(self.next, 0))?;
        self.add(self.next, 0, sizes);
        self.trim()
    }
    fn trim(&mut self) -> Result<()> {
        while self.bytes > self.limit {
            let s = &self.segments[0];
            self.ack((s.id, s.offset))?;
            self.dropped += 1
        }
        Ok(())
    }
    pub fn front(&self) -> Result<Option<(Cursor, Message)>> {
        let Some(s) = self.segments.front() else {
            return Ok(None);
        };
        let mut f = File::open(self.path(s.id, s.offset))?;
        f.seek(SeekFrom::Start(s.offset))?;
        let b = read_record(&mut f)?;
        let n = u16::from_le_bytes([b[0], b[1]]) as usize + 2;
        let end = b.len() - 2;
        ensure!(n <= end);
        Ok(Some((
            (s.id, s.offset),
            Message {
                topic: String::from_utf8(b[2..n].to_vec())?,
                payload: b[n..end].to_vec(),
                qos: b[end],
                retain: b[end + 1] != 0,
            },
        )))
    }
    // Eviction may advance the head while a PUBACK is in flight.
    pub fn ack(&mut self, key: Cursor) -> Result<()> {
        let Some(s) = self.segments.front() else {
            return Ok(());
        };
        if key != (s.id, s.offset) {
            return Ok(());
        }
        let size = s.sizes[0];
        let path = self.path(s.id, s.offset);
        if s.sizes.len() == 1 {
            fs::remove_file(path)?;
            self.segments.pop_front();
        } else {
            fs::rename(path, self.path(s.id, s.offset + size))?;
            let s = &mut self.segments[0];
            s.offset += size;
            s.sizes.pop_front();
        }
        self.entries -= 1;
        self.bytes -= size;
        Ok(())
    }
}

#[test]
#[allow(clippy::unwrap_used)]
fn ac_m9_04_reopen_evict_and_crc() {
    let dir = tempfile::tempdir().unwrap();
    let open = || Queue::open(dir.path().into(), 28);
    let message = |n| Message {
        topic: "t".into(),
        payload: vec![n],
        qos: 1,
        retain: false,
    };
    let mut q = open().unwrap();
    q.append(vec![message(1), message(2)]).unwrap();
    let key = q.front().unwrap().unwrap().0;
    q.append(vec![message(3)]).unwrap();
    assert_eq!(q.dropped, 1);
    q.ack(key).unwrap();
    drop(q);
    let mut q = open().unwrap();
    let (key, m) = q.front().unwrap().unwrap();
    assert_eq!(m.payload, [2]);
    q.ack(key).unwrap();
    drop(q);
    let q = open().unwrap();
    let ((id, offset), m) = q.front().unwrap().unwrap();
    assert_eq!(m.payload, [3]);
    let path = q.path(id, offset);
    let mut bytes = fs::read(&path).unwrap();
    bytes[4] ^= 1;
    fs::write(path, bytes).unwrap();
    drop(q);
    assert!(open().is_err())
}
