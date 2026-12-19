//! Token usage read from backend responses.
//!
//! Ferrum keeps the last bytes of each successful response and looks for the usage fields
//! that model servers report:
//!
//! * OpenAI format (vLLM, llama.cpp, TGI, LocalAI, Ollama's `/v1`): `prompt_tokens` and
//!   `completion_tokens`, at the end of a JSON answer, or in the last chunk of a stream when
//!   the client sends `"stream_options": {"include_usage": true}`.
//! * Ollama's native API: `prompt_eval_count` and `eval_count` in the final object.
//! * Anthropic format: `input_tokens` and `output_tokens`.
//!
//! When a field appears several times (streams), the last value wins, because servers report
//! cumulative counts.

/// Bytes kept from the end of a response. Usage is always in the last object or chunk.
pub const TAIL: usize = 16 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Usage {
    pub prompt: u64,
    pub completion: u64,
}

const FORMATS: [(&str, &str); 3] = [
    ("\"prompt_tokens\"", "\"completion_tokens\""),
    ("\"prompt_eval_count\"", "\"eval_count\""),
    ("\"input_tokens\"", "\"output_tokens\""),
];

/// Usage found in the end of a response, if any.
pub fn parse(tail: &[u8]) -> Option<Usage> {
    FORMATS.iter().find_map(|(p, c)| {
        let prompt = last_number(tail, p.as_bytes());
        let completion = last_number(tail, c.as_bytes());
        (prompt.is_some() || completion.is_some()).then(|| Usage {
            prompt: prompt.unwrap_or(0),
            completion: completion.unwrap_or(0),
        })
    })
}

/// Value of the last `"key": <integer>` in `hay`. Keys inside JSON strings are escaped
/// (`\"key\"`) and therefore never match.
fn last_number(hay: &[u8], key: &[u8]) -> Option<u64> {
    let mut end = hay.len();
    while let Some(pos) = find_last(&hay[..end], key) {
        end = pos;
        let mut rest = hay[pos + key.len()..]
            .iter()
            .copied()
            .skip_while(|b| *b == b' ');
        if rest.next() != Some(b':') {
            continue;
        }
        let digits: Vec<u8> = rest
            .skip_while(|b| b.is_ascii_whitespace())
            .take_while(u8::is_ascii_digit)
            .collect();
        if let Some(n) = std::str::from_utf8(&digits)
            .ok()
            .and_then(|d| d.parse().ok())
        {
            return Some(n);
        }
    }
    None
}

fn find_last(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.len() > hay.len() {
        return None;
    }
    (0..=hay.len() - needle.len())
        .rev()
        .find(|&i| &hay[i..i + needle.len()] == needle)
}

/// Rolling buffer of the end of a response.
#[derive(Default)]
pub struct Tail(Vec<u8>);

impl Tail {
    pub fn push(&mut self, chunk: &[u8]) {
        if chunk.len() >= TAIL {
            self.0.clear();
            self.0.extend_from_slice(&chunk[chunk.len() - TAIL..]);
            return;
        }
        self.0.extend_from_slice(chunk);
        // Trim in batches so a stream of small chunks doesn't move bytes on every chunk.
        if self.0.len() > 2 * TAIL {
            self.0.drain(..self.0.len() - TAIL);
        }
    }

    pub fn usage(&self) -> Option<Usage> {
        parse(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn openai_json() {
        let body = br#"{"id":"x","choices":[{"message":{"content":"Hi"}}],"usage":{"prompt_tokens": 12,"completion_tokens":34,"total_tokens":46}}"#;
        assert_eq!(
            parse(body),
            Some(Usage {
                prompt: 12,
                completion: 34
            })
        );
    }

    #[test]
    fn openai_stream_with_usage_chunk() {
        let body = b"data: {\"choices\":[{\"delta\":{\"content\":\"a\"}}]}\n\ndata: {\"choices\":[],\"usage\":{\"prompt_tokens\":5,\"completion_tokens\":2}}\n\ndata: [DONE]\n\n";
        assert_eq!(
            parse(body),
            Some(Usage {
                prompt: 5,
                completion: 2
            })
        );
    }

    #[test]
    fn ollama_native() {
        let body = b"{\"message\":{\"content\":\"a\"},\"done\":false}\n{\"done\":true,\"prompt_eval_count\":26,\"eval_count\":290}\n";
        assert_eq!(
            parse(body),
            Some(Usage {
                prompt: 26,
                completion: 290
            })
        );
    }

    #[test]
    fn anthropic_stream_takes_last_values() {
        let body = b"event: message_start\ndata: {\"message\":{\"usage\":{\"input_tokens\":25,\"output_tokens\":1}}}\n\nevent: message_delta\ndata: {\"usage\":{\"output_tokens\":15}}\n\n";
        assert_eq!(
            parse(body),
            Some(Usage {
                prompt: 25,
                completion: 15
            })
        );
    }

    #[test]
    fn keys_inside_text_are_ignored() {
        let body = br#"{"choices":[{"message":{"content":"say \"prompt_tokens\": 999"}}]}"#;
        assert_eq!(parse(body), None);
        assert_eq!(parse(b"no usage here"), None);
    }

    #[test]
    fn tail_keeps_the_end() {
        let mut t = Tail::default();
        for _ in 0..5000 {
            t.push(b"data: {\"choices\":[{\"delta\":{\"content\":\"token\"}}]}\n\n");
        }
        t.push(br#"{"usage":{"prompt_tokens":7,"completion_tokens":5000}}"#);
        assert!(t.0.len() <= 2 * TAIL);
        assert_eq!(
            t.usage(),
            Some(Usage {
                prompt: 7,
                completion: 5000
            })
        );
        let mut big = Tail::default();
        big.push(&vec![b'x'; 3 * TAIL]);
        assert_eq!(big.0.len(), TAIL);
    }
}
