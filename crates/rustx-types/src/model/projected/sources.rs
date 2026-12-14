//! Ordered Derived evidence. The wire format remains an array of complete references.
use serde::{Deserialize, Serialize, de, ser::SerializeSeq};
use std::{
    fmt,
    fs::File,
    io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write},
    sync::{Arc, Mutex},
};

const INLINE_BYTES: usize = 64 * 1024;

#[cfg(any(test, feature = "test-fixtures"))]
thread_local! {static PEAK_INLINE_BYTES: std::cell::Cell<usize> = const {std::cell::Cell::new(0)};}

#[derive(Clone, Debug)]
pub struct SourceRefs<T>(Storage<T>);

#[derive(Clone, Debug)]
enum Storage<T> {
    Inline(Vec<T>),
    File(Arc<Mutex<File>>, usize),
}

impl<T> Default for SourceRefs<T> {
    fn default() -> Self {
        Self(Storage::Inline(Vec::new()))
    }
}

impl<T> SourceRefs<T> {
    #[cfg(any(test, feature = "test-fixtures"))]
    pub fn take_peak_inline_bytes() -> usize {
        PEAK_INLINE_BYTES.with(|peak| peak.replace(0))
    }
    #[cfg(any(test, feature = "test-fixtures"))]
    pub fn is_spooled(&self) -> bool {
        matches!(self.0, Storage::File(..))
    }
    pub fn len(&self) -> usize {
        match &self.0 {
            Storage::Inline(v) => v.len(),
            Storage::File(_, n) => *n,
        }
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    pub fn single(&self) -> Option<&T> {
        if let Storage::Inline(v) = &self.0
            && let [one] = v.as_slice()
        {
            Some(one)
        } else {
            None
        }
    }
}

// Independent readers share the anonymous file, never its cursor position.
struct Cursor<'a> {
    file: &'a Mutex<File>,
    offset: u64,
}
impl Read for Cursor<'_> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        let mut file = self
            .file
            .lock()
            .map_err(|_| io::Error::other("source spool lock"))?;
        file.seek(SeekFrom::Start(self.offset))?;
        let n = file.read(bytes)?;
        self.offset += n as u64;
        Ok(n)
    }
}

impl<T: Clone + de::DeserializeOwned> SourceRefs<T> {
    pub fn try_iter(&self) -> impl Iterator<Item = io::Result<T>> + '_ {
        let (inline, file) = match &self.0 {
            Storage::Inline(v) => (v.as_slice(), None),
            Storage::File(file, count) => (&[][..], Some((file, *count))),
        };
        inline
            .iter()
            .cloned()
            .map(Ok)
            .chain(file.into_iter().flat_map(|(file, count)| {
                let mut stream = serde_json::Deserializer::from_reader(BufReader::new(Cursor {
                    file,
                    offset: 0,
                }))
                .into_iter::<T>();
                (0..count).map(move |_| {
                    stream
                        .next()
                        .ok_or_else(|| io::Error::other("short source spool"))?
                        .map_err(Into::into)
                })
            }))
    }
    #[cfg(any(test, feature = "test-fixtures"))]
    pub fn iter(&self) -> impl Iterator<Item = T> + '_ {
        self.try_iter()
            .map(|r| r.expect("read immutable source spool"))
    }
    pub fn remap<E>(
        &mut self,
        mut map: impl FnMut(&mut T) -> Result<(), E>,
        io: impl Fn(io::Error) -> E,
    ) -> Result<(), E>
    where
        T: Serialize,
    {
        let mut writer = SourceWriter::default();
        for source in self.try_iter() {
            let mut source = source.map_err(&io)?;
            map(&mut source)?;
            writer.push(source).map_err(&io)?;
        }
        *self = writer.finish().map_err(io)?;
        Ok(())
    }
    pub fn find(&self, matches: impl Fn(&T) -> bool) -> io::Result<Option<T>> {
        for source in self.try_iter() {
            let source = source?;
            if matches(&source) {
                return Ok(Some(source));
            }
        }
        Ok(None)
    }
    pub fn contains(&self, value: &T) -> io::Result<bool>
    where
        T: PartialEq,
    {
        Ok(self.find(|source| source == value)?.is_some())
    }
    #[cfg(any(test, feature = "test-fixtures"))]
    pub fn fixture_mut(&mut self) -> &mut Vec<T> {
        let Storage::Inline(v) = &mut self.0 else {
            unreachable!()
        };
        v
    }
}
impl<T: Clone + PartialEq + de::DeserializeOwned> PartialEq for SourceRefs<T> {
    fn eq(&self, other: &Self) -> bool {
        self.len() == other.len()
            && self
                .try_iter()
                .zip(other.try_iter())
                .all(|pair| matches!(pair, (Ok(a), Ok(b)) if a == b))
    }
}
impl<T: Clone + Serialize + de::DeserializeOwned> Serialize for SourceRefs<T> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(self.len()))?;
        for value in self.try_iter() {
            seq.serialize_element(&value.map_err(serde::ser::Error::custom)?)?;
        }
        seq.end()
    }
}

pub struct SourceWriter<T> {
    inline: Vec<T>,
    bytes: usize,
    count: usize,
    file: Option<BufWriter<File>>,
}
impl<T> Default for SourceWriter<T> {
    fn default() -> Self {
        Self {
            inline: Vec::new(),
            bytes: 0,
            count: 0,
            file: None,
        }
    }
}
impl<T: Serialize> SourceWriter<T> {
    pub fn push(&mut self, value: T) -> io::Result<()> {
        if self.file.is_none() {
            self.bytes += serde_json::to_vec(&value)?.len();
            if self.bytes > INLINE_BYTES && self.count != 0 {
                let mut file = BufWriter::new(tempfile::tempfile()?);
                for r in std::mem::take(&mut self.inline) {
                    serde_json::to_writer(&mut file, &r)?;
                    file.write_all(b"\n")?;
                }
                self.file = Some(file);
            }
        }
        if let Some(file) = &mut self.file {
            serde_json::to_writer(&mut *file, &value)?;
            file.write_all(b"\n")?;
        } else {
            #[cfg(any(test, feature = "test-fixtures"))]
            PEAK_INLINE_BYTES.with(|peak| peak.set(peak.get().max(self.bytes)));
            self.inline.push(value);
        }
        self.count += 1;
        Ok(())
    }
    pub fn finish(self) -> io::Result<SourceRefs<T>> {
        Ok(SourceRefs(match self.file {
            Some(file) => Storage::File(
                Arc::new(Mutex::new(
                    file.into_inner()
                        .map_err(std::io::IntoInnerError::into_error)?,
                )),
                self.count,
            ),
            None => Storage::Inline(self.inline),
        }))
    }
}
impl<T: Serialize> FromIterator<T> for SourceRefs<T> {
    fn from_iter<I: IntoIterator<Item = T>>(iter: I) -> Self {
        let mut writer = SourceWriter::default();
        for value in iter {
            writer.push(value).expect("write source spool");
        }
        writer.finish().expect("flush source spool")
    }
}
impl<T: Serialize, const N: usize> From<[T; N]> for SourceRefs<T> {
    fn from(values: [T; N]) -> Self {
        if N <= 1 {
            return Self(Storage::Inline(values.into()));
        }
        values.into_iter().collect()
    }
}
impl<T: Serialize> From<Vec<T>> for SourceRefs<T> {
    fn from(v: Vec<T>) -> Self {
        v.into_iter().collect()
    }
}
impl<'de, T: Deserialize<'de> + Serialize> Deserialize<'de> for SourceRefs<T> {
    fn deserialize<D: de::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct References<T>(std::marker::PhantomData<T>);
        impl<'de, T: Deserialize<'de> + Serialize> de::Visitor<'de> for References<T> {
            type Value = SourceRefs<T>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("source references")
            }
            fn visit_seq<A: de::SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut writer = SourceWriter::default();
                while let Some(value) = seq.next_element()? {
                    writer.push(value).map_err(de::Error::custom)?;
                }
                writer.finish().map_err(de::Error::custom)
            }
        }
        d.deserialize_seq(References(std::marker::PhantomData))
    }
}
