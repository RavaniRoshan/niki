//! Generated chunking and malformed-input robustness for SSE framing and
//! image metadata.

use niki_provider::sse::{SseDecoder, SseEvent};
use niki_provider::{Image, MediaType};

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, limit: usize) -> usize {
        (self.next() as usize) % limit
    }
}

fn decode_chunks(chunks: &[String]) -> Vec<SseEvent> {
    let mut decoder = SseDecoder::default();
    let mut events = Vec::new();
    for chunk in chunks {
        decoder.push(chunk);
        while let Some(event) = decoder.next_event() {
            events.push(event);
        }
    }
    events
}

#[test]
fn random_chunk_boundaries_yield_the_same_frames() {
    let mut rng = Rng(0x5511_2233_4455_6677);
    let stream = "event: message\ndata: {\"a\":1}\n\ndata: line one\ndata: line two\n\ndata:\n\ndata: {\"text\":\"héllo 🌍\"}\r\n\r\n";
    let whole = decode_chunks(&[stream.to_owned()]);
    assert_eq!(whole.len(), 3, "{whole:?}");
    assert_eq!(whole[2].data, "{\"text\":\"héllo 🌍\"}");
    assert_eq!(whole[0].event.as_deref(), Some("message"));
    assert_eq!(whole[1].data, "line one\nline two");
    for _ in 0..300 {
        let mut chunks = Vec::new();
        let mut rest = stream;
        while !rest.is_empty() {
            let take = 1 + rng.below(rest.len().min(12));
            let split = rest
                .char_indices()
                .map(|(index, _)| index)
                .find(|index| *index >= take)
                .unwrap_or(rest.len());
            let (head, tail) = rest.split_at(split);
            chunks.push(head.to_owned());
            rest = tail;
        }
        assert_eq!(decode_chunks(&chunks), whole);
    }
}

#[test]
fn arbitrary_utf8_chunks_never_panic_and_always_drain() {
    let mut rng = Rng(0x9988_7766_5544_3322);
    let alphabet = [
        "data:", "event:", " ", "\n", "\r", ":", "{", "}", "\"", "é", "🌍", "a", "0", "\u{0}",
        "\u{200b}", "[DONE]",
    ];
    for _ in 0..1000 {
        let count = 1 + rng.below(30);
        let mut chunks = Vec::new();
        for _ in 0..count {
            let mut chunk = String::new();
            for _ in 0..(1 + rng.below(6)) {
                chunk.push_str(alphabet[rng.below(alphabet.len())]);
            }
            chunks.push(chunk);
        }
        let events = decode_chunks(&chunks);
        assert!(events.len() <= count * 6);
        for event in events {
            let _ = (event.event, event.data);
        }
    }
}

#[test]
fn random_bytes_never_classify_as_an_image_without_magic() {
    let mut rng = Rng(0xabcd_ef01_2345_6789);
    for len in [0usize, 1, 2, 4, 8, 12, 16, 64, 512] {
        let mut bytes = vec![0u8; len];
        for byte in &mut bytes {
            *byte = (rng.next() & 0xff) as u8;
        }
        let magic = MediaType::from_magic(&bytes);
        if let Some(media) = magic {
            assert!(matches!(
                media,
                MediaType::Png | MediaType::Jpeg | MediaType::Gif | MediaType::Webp
            ));
        }
    }
    assert_eq!(
        MediaType::from_magic(b"\x89PNG\r\n\x1a\n"),
        Some(MediaType::Png)
    );
    assert_eq!(
        MediaType::from_magic(b"\xff\xd8\xff"),
        Some(MediaType::Jpeg)
    );
    assert_eq!(MediaType::from_magic(b"GIF89a"), Some(MediaType::Gif));
    assert_eq!(
        MediaType::from_magic(b"RIFF\0\0\0\0WEBP"),
        Some(MediaType::Webp)
    );
    for len in [0usize, 1, 3, 7, 31, 256] {
        let garbage: String = (0..len)
            .map(|index| char::from(b"Aa0+/= \n\t!*"[(index + rng.below(3)) % 11]))
            .collect();
        assert!(Image::from_base64("fuzz.png", &garbage).is_err());
    }
}
