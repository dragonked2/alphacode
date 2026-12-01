//! Wire types for the muse.ai personal gateway.
//!
//! Hand-written `prost` messages matching the two descriptor sets the muse.ai
//! web client ships (`noise_transport.proto`, `noise_envelope.proto`). Field
//! numbers and types were re-derived from the descriptors, not guessed. Keeping
//! them as plain Rust structs avoids a `prost-build`/protoc dependency at build
//! time, which the cross-platform build must not require.

/// `ingress_rev_proxy.NoiseTransportFrame`
#[derive(Clone, PartialEq, ::prost::Message)]
pub struct NoiseTransportFrame {
    #[prost(int64, tag = "1")]
    pub chunk_id: i64,
    #[prost(uint32, tag = "2")]
    pub chunk_index: u32,
    #[prost(uint32, tag = "3")]
    pub total_chunks: u32,
    #[prost(bytes = "vec", tag = "4")]
    pub payload: Vec<u8>,
}

/// `hatch.noise.ServiceRequest`
#[derive(Clone, PartialEq, ::prost::Message)]
pub struct ServiceRequest {
    /// `hatch.noise.ServiceType` (daemon=0, sentinel=1, vault=2, authd=3, ...)
    #[prost(int32, tag = "1")]
    pub service: i32,
    #[prost(bytes = "vec", tag = "2")]
    pub payload: Vec<u8>,
}

/// `hatch.noise.ServiceResponse`
#[derive(Clone, PartialEq, ::prost::Message)]
pub struct ServiceResponse {
    #[prost(bytes = "vec", tag = "1")]
    pub payload: Vec<u8>,
}

/// `hatch.noise.ServiceFrame`
#[derive(Clone, PartialEq, ::prost::Message)]
pub struct ServiceFrame {
    #[prost(int64, tag = "1")]
    pub stream_id: i64,
    #[prost(message, optional, tag = "2")]
    pub request: Option<ApplicationRequest>,
    #[prost(message, optional, tag = "3")]
    pub response: Option<ApplicationResponse>,
    #[prost(message, optional, tag = "4")]
    pub body_chunk: Option<BodyChunk>,
    #[prost(message, optional, tag = "5")]
    pub reset: Option<Reset>,
}

#[derive(Clone, PartialEq, ::prost::Message)]
pub struct Header {
    #[prost(string, tag = "1")]
    pub key: String,
    #[prost(string, tag = "2")]
    pub value: String,
}

#[derive(Clone, PartialEq, ::prost::Message)]
pub struct ApplicationRequest {
    #[prost(string, tag = "1")]
    pub verb: String,
    #[prost(string, tag = "2")]
    pub path: String,
    #[prost(message, repeated, tag = "3")]
    pub headers: Vec<Header>,
    #[prost(bytes = "vec", tag = "4")]
    pub body: Vec<u8>,
    #[prost(bool, tag = "5")]
    pub end_body: bool,
}

#[derive(Clone, PartialEq, ::prost::Message)]
pub struct ApplicationResponse {
    #[prost(int32, tag = "1")]
    pub status: i32,
    #[prost(message, repeated, tag = "2")]
    pub headers: Vec<Header>,
    #[prost(bytes = "vec", tag = "3")]
    pub body: Vec<u8>,
    #[prost(bool, tag = "4")]
    pub end_body: bool,
}

#[derive(Clone, PartialEq, ::prost::Message)]
pub struct BodyChunk {
    #[prost(bytes = "vec", tag = "1")]
    pub data: Vec<u8>,
    #[prost(bool, tag = "2")]
    pub end_body: bool,
}

#[derive(Clone, PartialEq, ::prost::Message)]
pub struct Reset {
    #[prost(int32, tag = "1")]
    pub code: i32,
    #[prost(string, tag = "2")]
    pub reason: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use prost::Message as _;

    /// Encode, decode, and assert the value survives the round trip.
    fn round_trip<T>(value: &T)
    where
        T: prost::Message + Default + PartialEq + std::fmt::Debug,
    {
        let bytes = value.encode_to_vec();
        let decoded = T::decode(&bytes[..]).expect("encoded bytes decode");
        assert_eq!(&decoded, value);
    }

    #[test]
    fn every_message_type_round_trips() {
        round_trip(&NoiseTransportFrame {
            chunk_id: -7,
            chunk_index: 2,
            total_chunks: 3,
            payload: vec![1, 2, 3],
        });
        round_trip(&ServiceRequest {
            service: 3,
            payload: b"daemon".to_vec(),
        });
        round_trip(&ServiceResponse {
            payload: b"reply".to_vec(),
        });
        round_trip(&Header {
            key: "content-type".to_string(),
            value: "application/json".to_string(),
        });
        round_trip(&ApplicationRequest {
            verb: "POST".to_string(),
            path: "/chat/stream".to_string(),
            headers: vec![Header {
                key: "x-request-id".to_string(),
                value: "req-1".to_string(),
            }],
            body: b"{}".to_vec(),
            end_body: true,
        });
        round_trip(&ApplicationResponse {
            status: 200,
            headers: vec![],
            body: b"ok".to_vec(),
            end_body: true,
        });
        round_trip(&BodyChunk {
            data: vec![9, 8, 7],
            end_body: false,
        });
        round_trip(&Reset {
            code: 42,
            reason: "gone".to_string(),
        });
        round_trip(&ServiceFrame {
            stream_id: 11,
            request: Some(ApplicationRequest {
                verb: "GET".to_string(),
                path: "/chat/history".to_string(),
                headers: vec![],
                body: vec![],
                end_body: true,
            }),
            response: None,
            body_chunk: Some(BodyChunk {
                data: vec![5],
                end_body: true,
            }),
            reset: Some(Reset {
                code: 1,
                reason: "reset".to_string(),
            }),
        });
    }

    #[test]
    fn default_messages_encode_to_nothing() {
        // Proto3 omits default-valued fields, so an all-default message is
        // zero bytes on the wire — a drift in a field's default handling
        // would show up here first.
        assert!(NoiseTransportFrame::default().encode_to_vec().is_empty());
        assert!(ServiceRequest::default().encode_to_vec().is_empty());
        assert!(ServiceResponse::default().encode_to_vec().is_empty());
        assert!(ServiceFrame::default().encode_to_vec().is_empty());
        assert!(Header::default().encode_to_vec().is_empty());
        assert!(ApplicationRequest::default().encode_to_vec().is_empty());
        assert!(ApplicationResponse::default().encode_to_vec().is_empty());
        assert!(BodyChunk::default().encode_to_vec().is_empty());
        assert!(Reset::default().encode_to_vec().is_empty());
    }

    #[test]
    fn wire_tags_match_the_hand_derived_field_numbers() {
        // Each case encodes a message with exactly one non-default field,
        // so the first byte is that field's tag: (field << 3) | wire_type.
        // Wire types: 0 = varint, 2 = length-delimited.
        // NoiseTransportFrame.chunk_id: field 1, varint.
        let bytes = NoiseTransportFrame {
            chunk_id: 1,
            ..Default::default()
        }
        .encode_to_vec();
        assert_eq!(bytes, [0x08, 0x01]);
        // NoiseTransportFrame.chunk_index: field 2, varint.
        let bytes = NoiseTransportFrame {
            chunk_index: 1,
            ..Default::default()
        }
        .encode_to_vec();
        assert_eq!(bytes, [0x10, 0x01]);
        // NoiseTransportFrame.total_chunks: field 3, varint.
        let bytes = NoiseTransportFrame {
            total_chunks: 1,
            ..Default::default()
        }
        .encode_to_vec();
        assert_eq!(bytes, [0x18, 0x01]);
        // NoiseTransportFrame.payload: field 4, length-delimited.
        let bytes = NoiseTransportFrame {
            payload: vec![0xAB],
            ..Default::default()
        }
        .encode_to_vec();
        assert_eq!(bytes, [0x22, 0x01, 0xAB]);
        // ServiceRequest.service: field 1, varint (300 encodes as AC 02).
        let bytes = ServiceRequest {
            service: 300,
            ..Default::default()
        }
        .encode_to_vec();
        assert_eq!(bytes, [0x08, 0xAC, 0x02]);
        // ServiceRequest.payload / ServiceResponse.payload: fields 2 / 1,
        // both length-delimited.
        let bytes = ServiceRequest {
            payload: vec![1],
            ..Default::default()
        }
        .encode_to_vec();
        assert_eq!(bytes, [0x12, 0x01, 0x01]);
        let bytes = ServiceResponse { payload: vec![1] }.encode_to_vec();
        assert_eq!(bytes, [0x0A, 0x01, 0x01]);
        // Header.key / .value: fields 1 / 2, strings.
        let bytes = Header {
            key: "k".to_string(),
            ..Default::default()
        }
        .encode_to_vec();
        assert_eq!(bytes, [0x0A, 0x01, b'k']);
        let bytes = Header {
            value: "v".to_string(),
            ..Default::default()
        }
        .encode_to_vec();
        assert_eq!(bytes, [0x12, 0x01, b'v']);
        // ApplicationRequest.end_body: field 5, varint (bool).
        let bytes = ApplicationRequest {
            end_body: true,
            ..Default::default()
        }
        .encode_to_vec();
        assert_eq!(bytes, [0x28, 0x01]);
        // ApplicationResponse.status: field 1, varint.
        let bytes = ApplicationResponse {
            status: 200,
            ..Default::default()
        }
        .encode_to_vec();
        assert_eq!(bytes, [0x08, 0xC8, 0x01]);
        // BodyChunk.end_body: field 2, varint (bool).
        let bytes = BodyChunk {
            end_body: true,
            ..Default::default()
        }
        .encode_to_vec();
        assert_eq!(bytes, [0x10, 0x01]);
        // Reset.code / .reason: fields 1 (varint) / 2 (string).
        let bytes = Reset {
            code: 1,
            ..Default::default()
        }
        .encode_to_vec();
        assert_eq!(bytes, [0x08, 0x01]);
        let bytes = Reset {
            reason: "r".to_string(),
            ..Default::default()
        }
        .encode_to_vec();
        assert_eq!(bytes, [0x12, 0x01, b'r']);
    }

    #[test]
    fn service_frame_submessages_land_on_their_tags() {
        // ServiceFrame's four optional submessages occupy fields 2..=5;
        // each encoded frame must open with that field's length-delimited
        // tag byte, so a swapped tag cannot hide behind a round trip.
        let frame = ServiceFrame {
            request: Some(ApplicationRequest::default()),
            ..Default::default()
        };
        assert_eq!(frame.encode_to_vec()[0], 0x12, "request is field 2");
        let frame = ServiceFrame {
            response: Some(ApplicationResponse::default()),
            ..Default::default()
        };
        assert_eq!(frame.encode_to_vec()[0], 0x1A, "response is field 3");
        let frame = ServiceFrame {
            body_chunk: Some(BodyChunk::default()),
            ..Default::default()
        };
        assert_eq!(frame.encode_to_vec()[0], 0x22, "body_chunk is field 4");
        let frame = ServiceFrame {
            reset: Some(Reset::default()),
            ..Default::default()
        };
        assert_eq!(frame.encode_to_vec()[0], 0x2A, "reset is field 5");
        // stream_id is field 1, varint.
        let frame = ServiceFrame {
            stream_id: 1,
            ..Default::default()
        };
        assert_eq!(frame.encode_to_vec(), [0x08, 0x01]);
    }
}
