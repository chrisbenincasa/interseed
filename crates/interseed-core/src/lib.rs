//! Core domain models, traits, error taxonomy, hashing, and chunk runner for `interseed`.

pub mod chunk_runner;
pub mod error;
pub mod hash;
pub mod transport;

pub use chunk_runner::{
    ChunkLedger, ChunkRecord, ChunkRunner, ChunkRunnerConfig, ChunkState, FileChunkLedger,
    MemoryChunkLedger, TransferStats, plan_chunks,
};
pub use error::{ErrorClass, TransferError, TransferResult};
pub use hash::{HashAlgorithm, hash_bytes, hash_file_sequential};
pub use transport::{BoxByteStream, ProbeReport, RemoteEntry, Transport, TransportCapabilities};
