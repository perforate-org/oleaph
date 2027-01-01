//! An image as a list of chunks, for a small machine.

use std::io;

use super::footprint::Footprint;
use super::{Chunk, Image, Mark, Span, Stage};

/// Chunks in memory, as a small machine might keep its image, each marked by
/// its place.
impl Image for Vec<Vec<u8>> {
    fn size(&self) -> u64 {
        let sizes = self.iter().map(Vec::len);
        u64::try_from(sizes.fold(0, usize::saturating_add)).unwrap_or(u64::MAX)
    }

    fn footprint(&self) -> Footprint {
        Footprint::NONE
    }

    fn first(&self, span: &Span) -> io::Result<Option<Chunk>> {
        let at = place(span.after());
        let end = u32::try_from(at.saturating_add(1)).unwrap_or(u32::MAX);
        let end = Mark::new(end.to_be_bytes().to_vec());
        let within = span.until().is_none_or(|until| end <= *until);
        let bytes = self.get(at).filter(|_| within);
        Ok(bytes.map(|bytes| Chunk::new(end, bytes.clone())))
    }

    fn parts(&self, _count: usize) -> io::Result<Vec<Mark>> {
        Ok(Vec::new())
    }
}

/// How many chunks end up to `mark`.
fn place(mark: &Mark) -> usize {
    let bytes = <[u8; 4]>::try_from(mark.as_bytes()).unwrap_or_default();
    usize::try_from(u32::from_be_bytes(bytes)).unwrap_or(usize::MAX)
}

/// Chunks kept in memory as they come.
impl Stage for Vec<Vec<u8>> {
    fn begin(&mut self, _size: u64) -> io::Result<Mark> {
        self.clear();
        Ok(Mark::START)
    }

    fn put(&mut self, after: &Mark, chunk: &Chunk) -> io::Result<()> {
        self.truncate(place(after));
        self.push(chunk.bytes().to_vec());
        Ok(())
    }

    fn clear(&mut self, span: &Span) -> io::Result<()> {
        self.truncate(place(span.after()));
        Ok(())
    }

    fn first(&self, span: &Span) -> io::Result<Option<Chunk>> {
        Image::first(self, span)
    }

    fn discard(self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{Chunk, Image, Mark, Span, Stage};

    #[test]
    fn a_list_is_read_and_taken_a_chunk_at_a_time() {
        let list = vec![vec![1], vec![2, 2]];
        let mut taken: Vec<Vec<u8>> = vec![vec![9]];
        assert_eq!(taken.begin(3).unwrap(), Mark::START);
        assert!(taken.is_empty(), "nothing stays");
        let mut after = Mark::START;
        while let Some(chunk) = Image::first(&list, &Span::new(after.clone(), None)).unwrap() {
            taken.put(&after, &chunk).unwrap();
            let span = Span::new(after, Some(chunk.end().clone()));
            let same: [Option<Chunk>; 2] =
                [Image::first(&list, &span), Stage::first(&taken, &span)].map(Result::unwrap);
            assert_eq!(same, [Some(chunk.clone()), Some(chunk.clone())]);
            after = chunk.end().clone();
        }
        assert_eq!(taken, list);
        let first = Image::first(&list, &Span::new(Mark::START, None)).unwrap();
        let rest = Span::new(first.unwrap().end().clone(), None);
        Stage::clear(&mut taken, &rest).unwrap();
        assert_eq!(taken, [[1]]);
    }
}
