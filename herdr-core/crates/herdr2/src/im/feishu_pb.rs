//! Pure-Rust protobuf wire encoder/decoder for Feishu/Lark WebSocket `pbbp2.Frame`.
//!
//! Schema:
//! ```protobuf
//! message Header { required string key = 1; required string value = 2; }
//! message Frame {
//!   required uint64 SeqID = 1;
//!   required uint64 LogID = 2;
//!   required int32  service = 3;
//!   required int32  method = 4;            // 0 = control, 1 = data
//!   repeated Header headers = 5;
//!   optional string payloadEncoding = 6;
//!   optional string payloadType = 7;
//!   optional bytes  payload = 8;
//!   optional string LogIDNew = 9;
//! }
//! ```

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PbHeader {
    pub key: String,
    pub value: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PbFrame {
    pub seq_id: u64,
    pub log_id: u64,
    pub service: i32,
    pub method: i32,
    pub headers: Vec<PbHeader>,
    pub payload_encoding: Option<String>,
    pub payload_type: Option<String>,
    pub payload: Option<Vec<u8>>,
    pub log_id_new: Option<String>,
}

impl PbFrame {
    pub fn header(&self, key: &str) -> Option<&str> {
        self.headers.iter().find(|h| h.key == key).map(|h| h.value.as_str())
    }

    pub fn ping(service_id: i32) -> Self {
        Self {
            seq_id: 0,
            log_id: 0,
            service: service_id,
            method: 0,
            headers: vec![PbHeader { key: "type".into(), value: "ping".into() }],
            ..Default::default()
        }
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(64 + self.payload.as_ref().map_or(0, Vec::len));
        // Field 1: SeqID (uint64)
        write_tag(&mut out, 1, 0);
        write_varint(&mut out, self.seq_id);
        // Field 2: LogID (uint64)
        write_tag(&mut out, 2, 0);
        write_varint(&mut out, self.log_id);
        // Field 3: service (int32)
        write_tag(&mut out, 3, 0);
        write_varint(&mut out, self.service as i64 as u64);
        // Field 4: method (int32)
        write_tag(&mut out, 4, 0);
        write_varint(&mut out, self.method as i64 as u64);
        // Field 5: repeated Header
        for h in &self.headers {
            let mut hb = Vec::with_capacity(h.key.len() + h.value.len() + 8);
            write_bytes_field(&mut hb, 1, h.key.as_bytes());
            write_bytes_field(&mut hb, 2, h.value.as_bytes());
            write_bytes_field(&mut out, 5, &hb);
        }
        if let Some(enc) = &self.payload_encoding {
            write_bytes_field(&mut out, 6, enc.as_bytes());
        }
        if let Some(pt) = &self.payload_type {
            write_bytes_field(&mut out, 7, pt.as_bytes());
        }
        if let Some(payload) = &self.payload {
            write_bytes_field(&mut out, 8, payload);
        }
        if let Some(log_new) = &self.log_id_new {
            write_bytes_field(&mut out, 9, log_new.as_bytes());
        }
        out
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        let mut frame = Self::default();
        let mut pos = 0;
        while pos < bytes.len() {
            let tag = read_varint(bytes, &mut pos)?;
            let field_num = tag >> 3;
            let wire_type = tag & 0x07;
            match (field_num, wire_type) {
                (1, 0) => frame.seq_id = read_varint(bytes, &mut pos)?,
                (2, 0) => frame.log_id = read_varint(bytes, &mut pos)?,
                (3, 0) => frame.service = read_varint(bytes, &mut pos)? as i32,
                (4, 0) => frame.method = read_varint(bytes, &mut pos)? as i32,
                (5, 2) => {
                    let slice = read_len_delimited(bytes, &mut pos)?;
                    frame.headers.push(decode_header(slice)?);
                }
                (6, 2) => {
                    let slice = read_len_delimited(bytes, &mut pos)?;
                    frame.payload_encoding = Some(String::from_utf8_lossy(slice).into_owned());
                }
                (7, 2) => {
                    let slice = read_len_delimited(bytes, &mut pos)?;
                    frame.payload_type = Some(String::from_utf8_lossy(slice).into_owned());
                }
                (8, 2) => {
                    let slice = read_len_delimited(bytes, &mut pos)?;
                    frame.payload = Some(slice.to_vec());
                }
                (9, 2) => {
                    let slice = read_len_delimited(bytes, &mut pos)?;
                    frame.log_id_new = Some(String::from_utf8_lossy(slice).into_owned());
                }
                (_, wt) => skip_field(bytes, &mut pos, wt)?,
            }
        }
        Ok(frame)
    }
}

fn decode_header(bytes: &[u8]) -> Result<PbHeader, String> {
    let mut header = PbHeader::default();
    let mut pos = 0;
    while pos < bytes.len() {
        let tag = read_varint(bytes, &mut pos)?;
        let field_num = tag >> 3;
        let wire_type = tag & 0x07;
        match (field_num, wire_type) {
            (1, 2) => {
                let s = read_len_delimited(bytes, &mut pos)?;
                header.key = String::from_utf8_lossy(s).into_owned();
            }
            (2, 2) => {
                let s = read_len_delimited(bytes, &mut pos)?;
                header.value = String::from_utf8_lossy(s).into_owned();
            }
            (_, wt) => skip_field(bytes, &mut pos, wt)?,
        }
    }
    Ok(header)
}

fn write_tag(out: &mut Vec<u8>, field_num: u64, wire_type: u64) {
    write_varint(out, (field_num << 3) | wire_type);
}

fn write_varint(out: &mut Vec<u8>, mut val: u64) {
    loop {
        let mut b = (val & 0x7f) as u8;
        val >>= 7;
        if val != 0 {
            b |= 0x80;
        }
        out.push(b);
        if val == 0 {
            break;
        }
    }
}

fn write_bytes_field(out: &mut Vec<u8>, field_num: u64, data: &[u8]) {
    write_tag(out, field_num, 2);
    write_varint(out, data.len() as u64);
    out.extend_from_slice(data);
}

fn read_varint(bytes: &[u8], pos: &mut usize) -> Result<u64, String> {
    let mut result = 0u64;
    let mut shift = 0u32;
    loop {
        if *pos >= bytes.len() {
            return Err("unexpected EOF reading protobuf varint".into());
        }
        let b = bytes[*pos];
        *pos += 1;
        result |= ((b & 0x7f) as u64) << shift;
        if (b & 0x80) == 0 {
            return Ok(result);
        }
        shift += 7;
        if shift >= 64 {
            return Err("protobuf varint overflow".into());
        }
    }
}

fn read_len_delimited<'a>(bytes: &'a [u8], pos: &mut usize) -> Result<&'a [u8], String> {
    let len = read_varint(bytes, pos)? as usize;
    if *pos + len > bytes.len() {
        return Err("protobuf length-delimited field exceeds buffer".into());
    }
    let slice = &bytes[*pos..*pos + len];
    *pos += len;
    Ok(slice)
}

fn skip_field(bytes: &[u8], pos: &mut usize, wire_type: u64) -> Result<(), String> {
    match wire_type {
        0 => {
            let _ = read_varint(bytes, pos)?;
            Ok(())
        }
        1 => {
            if *pos + 8 > bytes.len() {
                return Err("protobuf 64-bit field EOF".into());
            }
            *pos += 8;
            Ok(())
        }
        2 => {
            let _ = read_len_delimited(bytes, pos)?;
            Ok(())
        }
        5 => {
            if *pos + 4 > bytes.len() {
                return Err("protobuf 32-bit field EOF".into());
            }
            *pos += 4;
            Ok(())
        }
        _ => Err(format!("unsupported protobuf wire type {wire_type}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_event_frame() {
        let orig = PbFrame {
            seq_id: 42,
            log_id: 123456789,
            service: 33554432,
            method: 1,
            headers: vec![
                PbHeader { key: "type".into(), value: "event".into() },
                PbHeader { key: "message_id".into(), value: "msg_abc".into() },
                PbHeader { key: "sum".into(), value: "1".into() },
                PbHeader { key: "seq".into(), value: "0".into() },
            ],
            payload_encoding: Some("json".into()),
            payload_type: Some("application/json".into()),
            payload: Some(br#"{"code":200}"#.to_vec()),
            log_id_new: Some("log-new-1".into()),
        };
        let encoded = orig.encode();
        let decoded = PbFrame::decode(&encoded).unwrap();
        assert_eq!(decoded, orig);
        assert_eq!(decoded.header("type"), Some("event"));
    }

    #[test]
    fn roundtrip_ping_frame() {
        let ping = PbFrame::ping(99);
        let decoded = PbFrame::decode(&ping.encode()).unwrap();
        assert_eq!(decoded.method, 0);
        assert_eq!(decoded.service, 99);
        assert_eq!(decoded.header("type"), Some("ping"));
    }
}
