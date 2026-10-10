//! Bounded file loading shared by credential consumers; each caller validates its format.
use crate::error::Error;
use std::{fs::File, io::Read, path::Path};

pub(crate) fn read(path: &Path, field: &str, max_bytes: usize) -> Result<Vec<u8>, Error> {
    let mut bytes = Vec::new();
    // Retain an overflow byte even after removing a terminal CRLF.
    File::open(path)
        .and_then(|file| file.take(max_bytes as u64 + 3).read_to_end(&mut bytes))
        .map_err(|error| {
            Error::caused(format!("{field}: failed to read {}", path.display()), error)
        })?;
    if bytes.ends_with(b"\n") {
        bytes.pop();
        if bytes.ends_with(b"\r") {
            bytes.pop();
        }
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_reads_remove_only_one_terminal_line_ending() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut id = [0; 8];
        getrandom::fill(&mut id)?;
        let path = std::env::temp_dir().join(format!("quikcast-secret-{}", u64::from_le_bytes(id)));
        let result = (|| -> Result<(), Box<dyn std::error::Error>> {
            for max in [512, 4096] {
                let secret = vec![b'x'; max];
                for ending in [b"".as_slice(), b"\n", b"\r\n"] {
                    std::fs::write(&path, [&secret, ending].concat())?;
                    assert_eq!(read(&path, "secret_file", max)?, secret);
                }
                std::fs::write(&path, vec![b'x'; max + 100])?;
                assert_eq!(read(&path, "secret_file", max)?.len(), max + 3);
                std::fs::write(&path, [vec![b'x'; max + 1], b"\r\n".to_vec()].concat())?;
                assert_eq!(read(&path, "secret_file", max)?.len(), max + 1);
            }
            for value in [b" secret \r".as_slice(), b"secret\n\n", b"secret\r\n\n"] {
                std::fs::write(&path, value)?;
                let expected = value.strip_suffix(b"\n").unwrap_or(value);
                assert_eq!(read(&path, "secret_file", 512)?, expected);
            }
            Ok(())
        })();
        std::fs::remove_file(&path)?;
        result
    }
}
