//! Many small files in one operation: one borrow, one buffer, one bulk transfer per
//! buffer load.
use super::*;
use std::collections::BTreeMap;

/// Files in the buffer start on their own cache line.
const ALIGN: u32 = 64;
/// Do not start another read with less room than this left in the buffer.
const MIN_ROOM: u32 = 4096;

fn align(n: u32) -> u32 {
    (n + ALIGN - 1) & !(ALIGN - 1)
}
impl Sdk<'_, '_> {
    /// The files read into the buffer so far, over E1 in one go.
    async fn collect(
        &mut self,
        loaded: &mut Vec<(usize, u32, u32)>,
        files: &mut [BatchFile],
    ) -> Result<()> {
        let used = loaded.iter().map(|(_, at, n)| at + n).max().unwrap_or(0);
        if used > 0 {
            self.call(self.p.cache, &[]).await?;
            let buffer = self.buffer()?;
            let raw = self.read_buffer(buffer, used).await?;
            for &(index, at, n) in loaded.iter() {
                files[index] = BatchFile::Bytes(raw[at as usize..(at + n) as usize].to_vec());
            }
        }
        loaded.clear();
        Ok(())
    }

    /// Read whole files. A file that cannot be opened or read, or that is larger than
    /// its limit, is reported and does not stop the others.
    pub(super) async fn read_many(&mut self, wanted: &[(String, u32)]) -> Result<Vec<BatchFile>> {
        self.close().await?;
        // One byte more than allowed, so a longer file shows itself.
        let sizes = || wanted.iter().map(|(_, most)| u64::from(*most) + 1);
        self.make_room(sizes().sum(), sizes().max().unwrap_or(0))
            .await?;
        let buffer = self.buffer()?;
        let mut files = vec![BatchFile::TooLarge; wanted.len()];
        let mut loaded = Vec::new();
        let (mut index, mut used) = (0, 0);
        while let Some((path, max_bytes)) = wanted.get(index) {
            let room = self.chunk - used;
            if used > 0 && room < MIN_ROOM {
                self.collect(&mut loaded, &mut files).await?;
                used = 0;
                continue;
            }
            if let Some(status) = self.try_open(path, 0).await? {
                files[index] = BatchFile::NotOpened(status);
                index += 1;
                continue;
            }
            let size = room.min(max_bytes.saturating_add(1));
            let handle = self.handle.expect("opened");
            let (status, n) = self
                .io(self.p.read, &[handle, size, buffer + used], true)
                .await?;
            require(
                status != 0 || n <= size,
                "SDK read returned an invalid count",
            )?;
            self.close().await?;
            if status != 0 {
                files[index] = BatchFile::NotRead(status);
            } else if n > *max_bytes {
                files[index] = BatchFile::TooLarge;
            } else if n == size {
                // The buffer ended before the file did: again with an empty buffer.
                if used > 0 {
                    self.collect(&mut loaded, &mut files).await?;
                    used = 0;
                    continue;
                }
                // Larger than the buffer: by itself, in more calls.
                if let Some(data) = self.read_file(path, *max_bytes, None).await? {
                    files[index] = BatchFile::Bytes(data);
                }
            } else {
                loaded.push((index, used, n));
                if n == 0 {
                    files[index] = BatchFile::Bytes(Vec::new());
                }
                used = align(used + n);
            }
            index += 1;
        }
        self.collect(&mut loaded, &mut files).await?;
        // The stock read reports an error, not zero bytes, at the end of a file, so also for an empty one.
        for (file, (path, _)) in files.iter_mut().zip(wanted) {
            if matches!(file, BatchFile::NotRead(_)) {
                let entries = self.scan(path, false).await?;
                if entries.len() == 1 && entries[0].bytes == 0 {
                    *file = BatchFile::Bytes(Vec::new());
                }
            }
        }
        Ok(files)
    }

    /// Write whole files and read every one back from the card. The bytes of a buffer
    /// load are uploaded and checked before its first file is touched. Any failure stops
    /// the batch.
    pub(super) async fn write_many(&mut self, files: &[(String, Vec<u8>)]) -> Result<()> {
        // Each file needs its bytes, one spare byte for the read-back, and the shift.
        let need = |data: &[u8]| align(data.len() as u32 + 1);
        require(
            files.iter().all(|(_, data)| data.len() < 1 << 30),
            "A file is too large for a group write",
        )?;
        self.close().await?;
        let sizes = || files.iter().map(|(_, data)| u64::from(need(data) + ALIGN));
        self.make_room(sizes().sum(), sizes().max().unwrap_or(0))
            .await?;
        let buffer = self.buffer()?;
        let mut first = 0;
        while let Some((path, data)) = files.get(first) {
            if need(data) + ALIGN > self.chunk {
                // Larger than the buffer: by itself, in more calls.
                self.write_file(path, data).await?;
                let back = self.read_file(path, data.len() as u32, None).await?;
                require(
                    back.as_ref() == Some(data),
                    &format!("Written file reads back differently ({path})"),
                )?;
                first += 1;
                continue;
            }
            let mut block = Vec::new();
            let mut end = first;
            while let Some((_, data)) = files.get(end)
                && block.len() as u32 + need(data) + ALIGN <= self.chunk
            {
                let at = block.len();
                block.extend_from_slice(data);
                block.resize(at + need(data) as usize, 0);
                end += 1;
            }
            let round = &files[first..end];
            if round.iter().any(|(_, data)| !data.is_empty()) {
                self.write_buffer(buffer, &block).await?;
            }
            let mut at = buffer;
            for (path, data) in round {
                let opened = self.try_open(path, 1).await?;
                require(
                    opened.is_none(),
                    &format!("Card open failed: {:#x} ({path})", opened.unwrap_or(0)),
                )?;
                if !data.is_empty() {
                    let handle = self.handle.expect("opened");
                    let (status, n) = self
                        .io(self.p.write, &[handle, data.len() as u32, at], true)
                        .await?;
                    require(
                        status == 0 && n as usize == data.len(),
                        &format!("SDK short/error write ({path})"),
                    )?;
                }
                self.close().await?;
                at += need(data);
            }
            // Back from the card in the opposite order and shifted, so no file lands on
            // its own uploaded bytes.
            let mut at = ALIGN;
            let mut places = Vec::new();
            for (path, data) in round.iter().rev().filter(|(_, data)| !data.is_empty()) {
                let opened = self.try_open(path, 0).await?;
                require(
                    opened.is_none(),
                    &format!("Card open failed: {:#x} ({path})", opened.unwrap_or(0)),
                )?;
                let handle = self.handle.expect("opened");
                let size = data.len() as u32 + 1;
                let (status, n) = self
                    .io(self.p.read, &[handle, size, buffer + at], true)
                    .await?;
                require(
                    status == 0 && n as usize == data.len(),
                    &format!("Written file reads back with another size ({path})"),
                )?;
                self.close().await?;
                places.push((at as usize, path, data));
                at += need(data);
            }
            if !places.is_empty() {
                self.call(self.p.cache, &[]).await?;
                let raw = self.read_buffer(buffer, at).await?;
                for (at, path, data) in places {
                    require(
                        raw[at..at + data.len()] == data[..],
                        &format!("Written file reads back differently ({path})"),
                    )?;
                }
            }
            first = end;
        }
        Ok(())
    }

    /// The files that match any of the patterns, as upper-case paths.
    async fn find(&mut self, patterns: &[String]) -> Result<BTreeSet<String>> {
        let mut found = BTreeSet::new();
        for pattern in patterns {
            let folder = &pattern[..pattern.rfind('\\').map_or(0, |i| i + 1)];
            for entry in self.scan(pattern, false).await? {
                found.insert(format!("{folder}{}", entry.name).to_ascii_uppercase());
            }
        }
        Ok(found)
    }

    /// Delete single files; the first one the camera refuses ends the round. The stock
    /// unlink does not answer for a file that is not there (X-T4 2.12, emulator), so only
    /// files just seen in the directory are given to it. Folders are never seen. Files
    /// the same patterns matched but nobody named must still be there at the end.
    pub(super) async fn delete_many(&mut self, paths: &[String]) -> Result<Response> {
        let patterns = covering_patterns(paths);
        let mut seen = self.find(&patterns).await?;
        let wanted: BTreeSet<_> = paths.iter().map(|p| p.to_ascii_uppercase()).collect();
        let others: Vec<_> = seen.difference(&wanted).cloned().collect();
        let (mut gone, mut refused) = (0, None);
        let mut unlinked = Vec::new();
        for path in paths {
            // Not in the listing: asked for by its own name before it counts as missing.
            if !seen.remove(&path.to_ascii_uppercase()) && self.scan(path, false).await?.is_empty()
            {
                gone += 1;
                continue;
            }
            let name = self.path(path)?;
            let (status, _) = self
                .io_after(vec![name], self.p.unlink, &[self.base()?], false)
                .await?;
            if status != 0 {
                refused = Some(status);
                break;
            }
            unlinked.push(path);
            gone += 1;
        }
        if !unlinked.is_empty() || refused.is_some() {
            let left = self.find(&patterns).await?;
            for path in others {
                require(
                    left.contains(&path),
                    &format!("Another card file disappeared ({path})"),
                )?;
            }
            for path in unlinked {
                require(
                    !left.contains(&path.to_ascii_uppercase()),
                    &format!("Deleted card file remains visible ({path})"),
                )?;
            }
        }
        Ok(Response::Deleted { gone, refused })
    }
}

/// Few directory patterns that match all the paths and not many other files: names that
/// differ in a digit or two share one with `?` there, as long as the numbers it stands
/// for are at most four times the files wanted.
fn covering_patterns(paths: &[String]) -> Vec<String> {
    let mut shapes = BTreeMap::<_, Vec<&str>>::new();
    for path in paths {
        let (folder, name) = path.rsplit_once('\\').unwrap_or(("", path));
        shapes
            .entry((folder, name.len(), name.rfind('.')))
            .or_default()
            .push(path);
    }
    let mut groups: Vec<_> = shapes.into_values().collect();
    let mut patterns = Vec::new();
    while let Some(group) = groups.pop() {
        let mut pattern = group[0].to_owned().into_bytes();
        let differs = |i: usize| {
            group
                .iter()
                .any(|p| p.as_bytes()[i] != group[0].as_bytes()[i])
        };
        let places: Vec<_> = (0..pattern.len()).filter(|&i| differs(i)).collect();
        if 10usize.saturating_pow(places.len() as u32) <= 4 * group.len() {
            for i in places {
                pattern[i] = b'?';
            }
            patterns.push(String::from_utf8(pattern).expect("ASCII path"));
        } else {
            let mut parts = BTreeMap::<u8, Vec<&str>>::new();
            for path in group {
                parts
                    .entry(path.as_bytes()[places[0]])
                    .or_default()
                    .push(path);
            }
            groups.extend(parts.into_values());
        }
    }
    patterns.sort();
    patterns
}

#[cfg(test)]
mod covering_pattern_tests {
    use super::covering_patterns;

    fn cover(names: &[&str]) -> Vec<String> {
        let paths: Vec<_> = names.iter().map(|n| format!("A:\\{n}")).collect();
        covering_patterns(&paths)
    }

    #[test]
    fn numbered_names_share_a_pattern_and_others_keep_their_own() {
        let many: Vec<_> = (0..60).map(|i| format!("DATA{i:04}.BIN")).collect();
        let many: Vec<_> = many.iter().map(|n| &n[..]).collect();
        assert_eq!(cover(&many), ["A:\\DATA00??.BIN"]);
        assert_eq!(cover(&many[..3]), ["A:\\DATA000?.BIN"]);
        // Two of a thousand photos: never a pattern that lists them all.
        let photos = [
            "DCIM\\100_FUJI\\DSCF0001.JPG",
            "DCIM\\100_FUJI\\DSCF0900.JPG",
        ];
        assert_eq!(cover(&photos), photos.map(|n| format!("A:\\{n}")));
        assert_eq!(
            cover(&[
                "CURVE.BIN",
                "DATA0001.BIN",
                "DATA0002.BIN",
                "DATA0003.BIN",
                "X\\CURVE.BIN"
            ]),
            ["A:\\CURVE.BIN", "A:\\DATA000?.BIN", "A:\\X\\CURVE.BIN"]
        );
        assert_eq!(cover(&["A.BIN", "A.BIN"]), ["A:\\A.BIN"]);
        assert!(cover(&[]).is_empty());
    }
}
