//! Pluggable transport backends (WebDAV/HTTPS multi-range, native pooled SFTP)
//! and remote SSH hashing for `interseed`.

#[cfg(feature = "webdav")]
pub mod webdav;

#[cfg(feature = "sftp")]
pub mod ssh;

#[cfg(feature = "sftp")]
pub mod sftp;

#[cfg(feature = "webdav")]
pub use webdav::{HttpVersionMode, WebDavAuth, WebDavConfig, WebDavTransport};

#[cfg(feature = "sftp")]
pub use sftp::{SftpConfig, SftpTransport};

#[cfg(feature = "sftp")]
pub use ssh::{
    HARD_MAX_SSH_SESSIONS, HostKeyPolicy, RemoteSshHasher, SshAuth, SshConfig, SshSessionPool,
    shell_escape_posix,
};
