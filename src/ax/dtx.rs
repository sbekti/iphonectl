//! DTX: the message format Apple's developer services use, here to talk to the accessibility service.
//!
//! Each message is a 32-byte header, then a 16-byte payload header, an auxiliary block holding the
//! arguments, and the payload itself (for a method call, the archived selector name). Long messages arrive
//! split into fragments, which [`read`] joins. All numbers are little-endian.

use anyhow::{Result, bail, ensure};
use tokio::io::{AsyncRead, AsyncReadExt};

use super::archive::{self, Obj};

const MAGIC: u32 = 0x1F3D_5B79;

/// Message types: the first byte of the payload header.
const ACK: u8 = 0;
const INVOCATION: u8 = 2;
const RETURN_VALUE: u8 = 3;

const AUX_NULL: u32 = 0x0A;
const AUX_STRING: u32 = 0x01;
const AUX_BYTES: u32 = 0x02;
const AUX_U32: u32 = 0x03;
const AUX_I64: u32 = 0x06;
const AUX_F64: u32 = 0x09;

/// A tree of a busy screen is a few megabytes. Anything far larger is garbage.
const MAX_MESSAGE: usize = 64 << 20;

/// The phone splits messages into a handful of fragments. This many means something is wrong.
const MAX_FRAGMENTS: usize = 4096;

#[derive(Debug, Clone)]
pub struct Message {
    pub identifier: u32,
    pub conversation: u32,
    pub channel: i32,
    pub expects_reply: bool,
    kind: u8,
    /// The byte arguments, in order. For the accessibility service each one is an archive.
    pub args: Vec<Vec<u8>>,
    data: Vec<u8>,
}

impl Message {
    pub fn selector(&self) -> Option<String> {
        if self.kind != INVOCATION {
            return None;
        }
        match archive::decode(&self.data) {
            Ok(Obj::Str(s)) => Some(s),
            _ => None,
        }
    }

    /// Whether this answers an earlier message rather than starting a new exchange.
    pub fn is_reply(&self) -> bool {
        self.conversation % 2 == 1
    }
}

pub async fn read<R: AsyncRead + Unpin>(reader: &mut R) -> Result<Message> {
    let mut payload = Vec::new();
    let mut header = [0u8; 32];
    for _ in 0..MAX_FRAGMENTS {
        reader.read_exact(&mut header).await?;
        let word =
            |i: usize| u32::from_le_bytes([header[i], header[i + 1], header[i + 2], header[i + 3]]);
        ensure!(
            word(0) == MAGIC,
            "the accessibility service sent something that isn't a DTX message"
        );
        let fragment = u16::from_le_bytes([header[8], header[9]]);
        let fragments = u16::from_le_bytes([header[10], header[11]]);
        // When a message is split, the first fragment is only a header announcing the rest.
        if fragments > 1 && fragment == 0 {
            continue;
        }
        let length = word(12) as usize;
        ensure!(
            payload.len() + length <= MAX_MESSAGE,
            "a DTX message was larger than {MAX_MESSAGE} bytes"
        );
        // Read what actually arrives rather than allocating whatever the header claims.
        let read = (&mut *reader).take(length as u64).read_to_end(&mut payload).await?;
        ensure!(read == length, "a DTX message was cut short");
        if u32::from(fragment) + 1 >= u32::from(fragments) {
            return Ok(parse(word(16), word(20), word(24) as i32, word(28) == 1, &payload));
        }
    }
    bail!("a DTX message came in more than {MAX_FRAGMENTS} fragments")
}

fn parse(
    identifier: u32,
    conversation: u32,
    channel: i32,
    expects_reply: bool,
    p: &[u8],
) -> Message {
    let mut message = Message {
        identifier,
        conversation,
        channel,
        expects_reply,
        kind: ACK,
        args: vec![],
        data: vec![],
    };
    if p.len() < 16 {
        return message;
    }
    let word = |i: usize| u32::from_le_bytes([p[i], p[i + 1], p[i + 2], p[i + 3]]) as usize;
    let body = &p[16..];
    let total = word(8).min(body.len());
    let aux_len = word(4).min(total);
    message.kind = p[0];
    message.args = aux_bytes(&body[..aux_len]);
    message.data = body[aux_len..total].to_vec();
    message
}

/// The byte values in an auxiliary block. The block starts with a 16-byte header, then each value is a type
/// followed by its contents. Keys are written as null values, which carry nothing.
fn aux_bytes(block: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut rest = block.get(16..).unwrap_or_default();
    let take = |n: usize, rest: &mut &[u8]| -> Option<Vec<u8>> {
        let (head, tail) = rest.split_at_checked(n)?;
        *rest = tail;
        Some(head.to_vec())
    };
    while let Some(kind) = take(4, &mut rest) {
        let kind = u32::from_le_bytes([kind[0], kind[1], kind[2], kind[3]]);
        let size = match kind {
            AUX_NULL => 0,
            AUX_STRING | AUX_BYTES => match take(4, &mut rest) {
                Some(n) => u32::from_le_bytes([n[0], n[1], n[2], n[3]]) as usize,
                None => break,
            },
            AUX_U32 => 4,
            AUX_I64 | AUX_F64 => 8,
            // An unknown type has an unknown size, so nothing after it can be read.
            _ => break,
        };
        let Some(value) = take(size, &mut rest) else { break };
        if kind == AUX_BYTES {
            out.push(value);
        }
    }
    out
}

/// A method call on the default channel. Each argument is an archive.
pub fn invocation(
    identifier: u32,
    selector: &str,
    args: &[Vec<u8>],
    expects_reply: bool,
) -> Vec<u8> {
    encode(identifier, 0, 0, expects_reply, INVOCATION, &aux(args), &archive::scalar(selector))
}

/// The answer to a message that wants one: an empty acknowledgement, or an archived return value.
pub fn reply(to: &Message, value: Option<Vec<u8>>) -> Vec<u8> {
    let (kind, data) = match value {
        Some(data) => (RETURN_VALUE, data),
        None => (ACK, Vec::new()),
    };
    encode(to.identifier, to.conversation.wrapping_add(1), to.channel, false, kind, &[], &data)
}

fn aux(args: &[Vec<u8>]) -> Vec<u8> {
    if args.is_empty() {
        return Vec::new();
    }
    let mut values = Vec::new();
    for arg in args {
        values.extend(AUX_NULL.to_le_bytes());
        values.extend(AUX_BYTES.to_le_bytes());
        values.extend((arg.len() as u32).to_le_bytes());
        values.extend(arg);
    }
    let mut block = Vec::with_capacity(16 + values.len());
    // A size hint, then the length of the values. The other two words are always zero.
    block.extend(496u32.to_le_bytes());
    block.extend(0u32.to_le_bytes());
    block.extend((values.len() as u32).to_le_bytes());
    block.extend(0u32.to_le_bytes());
    block.extend(values);
    block
}

fn encode(
    identifier: u32,
    conversation: u32,
    channel: i32,
    expects_reply: bool,
    kind: u8,
    aux: &[u8],
    data: &[u8],
) -> Vec<u8> {
    let payload_len = 16 + aux.len() + data.len();
    let mut out = Vec::with_capacity(32 + payload_len);
    out.extend(MAGIC.to_le_bytes());
    out.extend(32u32.to_le_bytes());
    out.extend(0u16.to_le_bytes()); // this fragment
    out.extend(1u16.to_le_bytes()); // of one
    out.extend((payload_len as u32).to_le_bytes());
    out.extend(identifier.to_le_bytes());
    out.extend(conversation.to_le_bytes());
    out.extend(channel.to_le_bytes());
    out.extend(u32::from(expects_reply).to_le_bytes());
    out.extend([kind, 0, 0, 0]);
    out.extend((aux.len() as u32).to_le_bytes());
    out.extend(((aux.len() + data.len()) as u32).to_le_bytes());
    out.extend(0u32.to_le_bytes());
    out.extend(aux);
    out.extend(data);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn read_back(bytes: &[u8]) -> Message {
        read(&mut &bytes[..]).await.expect("reading the message back")
    }

    #[tokio::test]
    async fn invocations_read_back() {
        let arg = archive::scalar(true);
        let m = read_back(&invocation(
            9,
            "clientNeedsAccessibility:",
            std::slice::from_ref(&arg),
            true,
        ))
        .await;
        assert_eq!((m.identifier, m.conversation, m.expects_reply), (9, 0, true));
        assert_eq!(m.selector().as_deref(), Some("clientNeedsAccessibility:"));
        assert_eq!(m.args, vec![arg]);
    }

    #[tokio::test]
    async fn replies_continue_the_conversation() {
        let asked = read_back(&invocation(4, "hostAPIVersion", &[], true)).await;
        let ack = read_back(&reply(&asked, None)).await;
        assert_eq!((ack.identifier, ack.conversation, ack.kind), (4, 1, ACK));
        assert!(ack.is_reply());
        let answer = read_back(&reply(&asked, Some(archive::scalar(7)))).await;
        assert_eq!(answer.kind, RETURN_VALUE);
        assert_eq!(archive::decode(&answer.data).ok(), Some(Obj::Int(7)));
    }

    /// One fragment: a header and its bytes.
    fn fragment(index: u16, count: u16, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend(MAGIC.to_le_bytes());
        out.extend(32u32.to_le_bytes());
        out.extend(index.to_le_bytes());
        out.extend(count.to_le_bytes());
        out.extend((data.len() as u32).to_le_bytes());
        out.extend([7u32, 0, 0, 0].iter().flat_map(|w| w.to_le_bytes()));
        out.extend(data);
        out
    }

    #[tokio::test]
    async fn joins_fragments() {
        let whole = &invocation(1, "hello", &[vec![1, 2, 3]], false)[32..];
        let (a, b) = whole.split_at(10);
        let bytes = [fragment(0, 3, &[]), fragment(1, 3, a), fragment(2, 3, b)].concat();
        let m = read_back(&bytes).await;
        assert_eq!(m.selector().as_deref(), Some("hello"));
        assert_eq!(m.args, vec![vec![1, 2, 3]]);
    }

    #[tokio::test]
    async fn refuses_bad_input() {
        assert!(read(&mut &b"garbage that is long enough for a header"[..]).await.is_err());
        // A header that promises more bytes than arrive.
        let mut short = fragment(0, 1, &[0; 10]);
        short[12..16].copy_from_slice(&50u32.to_le_bytes());
        assert!(read(&mut &short[..]).await.is_err());
        // Endless fragments that carry nothing.
        let endless: Vec<u8> =
            (0..=MAX_FRAGMENTS).flat_map(|_| fragment(1, u16::MAX, &[])).collect();
        assert!(read(&mut &endless[..]).await.is_err());
    }

    #[test]
    fn skips_values_it_does_not_need() {
        let mut block = vec![0; 16];
        for (kind, payload) in
            [(AUX_NULL, vec![]), (AUX_U32, vec![1, 0, 0, 0]), (AUX_I64, vec![0; 8])]
        {
            block.extend(kind.to_le_bytes());
            block.extend(payload);
        }
        block.extend(AUX_BYTES.to_le_bytes());
        block.extend(2u32.to_le_bytes());
        block.extend([9, 9]);
        assert_eq!(aux_bytes(&block), vec![vec![9, 9]]);
    }
}
