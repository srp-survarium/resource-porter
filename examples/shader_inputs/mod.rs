// SPDX-License-Identifier: GPL-3.0-or-later
//! Shared by the 0.26g lighting and forward fog pack generators. Record the
//! precise programs the chosen layers supply, or require their HLSL rebuilds.
use anyhow::{Context, Result, ensure};
use std::fs::{self, File};
use std::io::Write;
use std::path::PathBuf;
use vostok_resource_porter::{ResourceDb, content_pack::sha256_hex};

pub enum Inputs {
    Retail,
    Record(File),
    Compiled(PathBuf),
}

impl Inputs {
    pub fn args() -> Result<(Self, Vec<PathBuf>)> {
        let mut args = std::env::args_os().skip(1).map(PathBuf::from).peekable();
        let inputs = match args.peek().and_then(|p| p.to_str()) {
            Some("--record-shader-inputs") => {
                args.next();
                let file = args
                    .next()
                    .context("--record-shader-inputs needs a new TSV file")?;
                Self::Record(File::create_new(file)?)
            }
            Some("--compiled-shaders") => {
                args.next();
                let dir = args
                    .next()
                    .context("--compiled-shaders needs a directory")?;
                ensure!(dir.is_dir(), "{} is not a directory", dir.display());
                Self::Compiled(dir)
            }
            _ => Self::Retail,
        };
        Ok((inputs, args.collect()))
    }

    pub fn read(&mut self, db: &mut ResourceDb, path: &str) -> Result<Vec<u8>> {
        self.shader(path, db.read(path)?)
            .with_context(|| format!("shader input {path}"))
    }

    fn shader(&mut self, path: &str, mut resource: Vec<u8>) -> Result<Vec<u8>> {
        if matches!(self, Self::Retail) {
            return Ok(resource);
        }
        let bytes = resource.get(..4).context("missing include count")?;
        let count = u32::from_le_bytes(bytes.try_into()?) as usize;
        let offset = count
            .checked_mul(264)
            .and_then(|n| n.checked_add(4))
            .context("include records overflow")?;
        let dxbc = resource
            .get(offset..)
            .context("truncated include records")?;
        ensure!(dxbc.starts_with(b"DXBC"), "no DXBC after include records");
        let digest = sha256_hex(dxbc);
        match self {
            Self::Record(file) => writeln!(file, "{digest}\t{path}")?,
            Self::Compiled(dir) => {
                let input = dir.join(format!("{digest}.dxbc"));
                let built =
                    fs::read(&input).with_context(|| format!("read {}", input.display()))?;
                ensure!(built == dxbc, "recompiled program differs from {digest}");
                // Keep the installed file's exact include records even for an
                // alias that is absent from the stock permutation registry.
                resource.truncate(offset);
                resource.extend_from_slice(&built);
            }
            Self::Retail => unreachable!(),
        }
        Ok(resource)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_rebuild_serves_two_different_resource_headers() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let folder = dir.path();
        let mut a = 1u32.to_le_bytes().to_vec();
        a.extend_from_slice(&[42; 264]);
        a.extend_from_slice(b"DXBC-test");
        let mut b = 0u32.to_le_bytes().to_vec();
        b.extend_from_slice(b"DXBC-test");
        let digest = sha256_hex(b"DXBC-test");
        let tsv = folder.join("inputs.tsv");
        let mut record = Inputs::Record(File::create_new(&tsv)?);
        record.shader("one", a.clone())?;
        record.shader("two", b.clone())?;
        drop(record);
        let log = fs::read_to_string(tsv)?;
        assert_eq!(log, format!("{digest}\tone\n{digest}\ttwo\n"));
        let mut source = Inputs::Compiled(folder.to_owned());
        let file = folder.join(format!("{digest}.dxbc"));
        assert!(source.shader("one", a.clone()).is_err());
        fs::write(&file, b"DXBC-other")?;
        assert!(source.shader("two", b.clone()).is_err());
        fs::write(&file, b"DXBC-test")?;
        assert_eq!(source.shader("one", a.clone())?, a);
        assert_eq!(source.shader("two", b.clone())?, b);
        Ok(())
    }

    #[test]
    fn malformed_records_are_errors() -> Result<()> {
        let mut inputs = Inputs::Record(tempfile::tempfile()?);
        for bytes in [&b""[..], &[255; 4], b"\0\0\0\0xxxx", b"\x01\0\0\0DXBC"] {
            assert!(inputs.shader("bad", bytes.to_vec()).is_err());
        }
        Ok(())
    }
}
