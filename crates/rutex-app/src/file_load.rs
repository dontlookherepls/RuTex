use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

const READ_CHUNK_BYTES: usize = 128 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
enum LoadPhase {
    Validating,
    Loading,
}

#[derive(Debug, PartialEq, Eq)]
pub enum FileLoadStep {
    Continue,
    Validated,
    Chunk(String),
    Finished,
}

/// Streams a text file in bounded chunks so opening a large file never
/// materialises a second full copy of its contents.
///
/// UTF-8 is validated in a first pass so that an invalid file never replaces
/// the editor's current contents, then the file is rewound and streamed to the
/// caller in small chunks.
pub struct PendingFileLoad {
    path: PathBuf,
    file: File,
    phase: LoadPhase,
    buffer: Vec<u8>,
    eof: bool,
}

impl PendingFileLoad {
    pub fn open(path: PathBuf) -> io::Result<Self> {
        let file = File::open(&path)?;
        Ok(Self {
            path,
            file,
            phase: LoadPhase::Validating,
            buffer: Vec::with_capacity(READ_CHUNK_BYTES + 4),
            eof: false,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn next_step(&mut self) -> io::Result<FileLoadStep> {
        loop {
            if self.buffer.len() < READ_CHUNK_BYTES && !self.eof {
                self.read_more()?;
            }

            match std::str::from_utf8(&self.buffer) {
                Ok(text) => {
                    if self.phase == LoadPhase::Validating {
                        self.buffer.clear();
                        if self.eof {
                            self.file.seek(SeekFrom::Start(0))?;
                            self.phase = LoadPhase::Loading;
                            self.eof = false;
                            return Ok(FileLoadStep::Validated);
                        }
                        return Ok(FileLoadStep::Continue);
                    }

                    if text.is_empty() {
                        return if self.eof {
                            Ok(FileLoadStep::Finished)
                        } else {
                            Ok(FileLoadStep::Continue)
                        };
                    }

                    let chunk = text.to_owned();
                    self.buffer.clear();
                    return Ok(FileLoadStep::Chunk(chunk));
                }
                Err(err) if err.error_len().is_none() => {
                    let valid = err.valid_up_to();
                    if self.eof {
                        return Err(invalid_utf8());
                    }
                    if valid == 0 {
                        // The whole buffer is an incomplete multi-byte
                        // character; read more before deciding.
                        self.read_more()?;
                        continue;
                    }

                    let chunk = if self.phase == LoadPhase::Loading {
                        Some(
                            std::str::from_utf8(&self.buffer[..valid])
                                .unwrap_or_default()
                                .to_owned(),
                        )
                    } else {
                        None
                    };
                    self.buffer.drain(..valid);
                    if let Some(chunk) = chunk {
                        return Ok(FileLoadStep::Chunk(chunk));
                    }
                    return Ok(FileLoadStep::Continue);
                }
                Err(_) => return Err(invalid_utf8()),
            }
        }
    }

    fn read_more(&mut self) -> io::Result<()> {
        if self.eof {
            return Ok(());
        }
        let prefix = self.buffer.len();
        self.buffer.resize(prefix + READ_CHUNK_BYTES, 0);
        let read = loop {
            match self.file.read(&mut self.buffer[prefix..]) {
                Ok(read) => break read,
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => return Err(err),
            }
        };
        self.buffer.truncate(prefix + read);
        if read == 0 {
            self.eof = true;
        }
        Ok(())
    }
}

fn invalid_utf8() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "stream did not contain valid UTF-8",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn temp_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("rutex-file-load-{}-{name}", std::process::id()))
    }

    #[test]
    fn streams_valid_utf8_across_chunk_boundaries() {
        let path = temp_path("utf8");
        let mut contents = "a".repeat(READ_CHUNK_BYTES - 1);
        contents.push('é');
        contents.push_str("tail\n");
        fs::write(&path, &contents).unwrap();

        let mut loader = PendingFileLoad::open(path.clone()).unwrap();
        assert_eq!(loader.path(), path.as_path());
        let mut output = String::new();
        let mut validated = false;
        let mut finished = false;
        for _ in 0..32 {
            match loader.next_step().unwrap() {
                FileLoadStep::Continue => {}
                FileLoadStep::Validated => validated = true,
                FileLoadStep::Chunk(chunk) => output.push_str(&chunk),
                FileLoadStep::Finished => {
                    finished = true;
                    break;
                }
            }
        }
        assert!(validated);
        assert!(finished);
        assert_eq!(output, contents);
        let _ = fs::remove_file(path);
    }

    #[test]
    fn handles_empty_files() {
        let path = temp_path("empty");
        fs::write(&path, "").unwrap();

        let mut loader = PendingFileLoad::open(path.clone()).unwrap();
        assert_eq!(loader.next_step().unwrap(), FileLoadStep::Validated);
        assert_eq!(loader.next_step().unwrap(), FileLoadStep::Finished);
        let _ = fs::remove_file(path);
    }

    #[test]
    fn rejects_invalid_utf8_before_loading() {
        let path = temp_path("invalid");
        fs::write(&path, [b'a', 0xff, b'b']).unwrap();

        let mut loader = PendingFileLoad::open(path.clone()).unwrap();
        let err = loader.next_step().unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        let _ = fs::remove_file(path);
    }

    #[test]
    fn rejects_invalid_utf8_in_later_chunk_before_loading() {
        let path = temp_path("invalid-later");
        let mut contents = vec![b'a'; READ_CHUNK_BYTES + 8];
        contents[READ_CHUNK_BYTES + 2] = 0xff;
        fs::write(&path, contents).unwrap();

        let mut loader = PendingFileLoad::open(path.clone()).unwrap();
        loop {
            match loader.next_step() {
                Ok(FileLoadStep::Validated) | Ok(FileLoadStep::Chunk(_)) => {
                    panic!("invalid file must not start loading")
                }
                Ok(FileLoadStep::Continue) => continue,
                Ok(FileLoadStep::Finished) => panic!("invalid file must not finish"),
                Err(err) => {
                    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
                    break;
                }
            }
        }
        let _ = fs::remove_file(path);
    }

    #[test]
    fn rejects_truncated_utf8_at_eof() {
        let path = temp_path("truncated");
        fs::write(&path, [b'a', 0xc3]).unwrap();

        let mut loader = PendingFileLoad::open(path.clone()).unwrap();
        let err = loop {
            match loader.next_step() {
                Ok(FileLoadStep::Validated) => panic!("should not validate"),
                Ok(_) => continue,
                Err(err) => break err,
            }
        };
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        let _ = fs::remove_file(path);
    }
}
