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
