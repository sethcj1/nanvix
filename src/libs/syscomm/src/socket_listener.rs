// Copyright(c) The Maintainers of Nanvix.
// Licensed under the MIT License.

//==================================================================================================
// Imports
//==================================================================================================

use crate::SocketStream;
use ::std::{
    io::{
        Error,
        Result,
    },
    net::SocketAddr,
};
use ::syslog::{
    error,
    trace,
};
use ::tokio::net::{
    TcpListener,
    TcpStream,
};
#[cfg(unix)]
use ::tokio::net::{
    UnixListener,
    UnixStream,
};

//==================================================================================================
// Structures
//==================================================================================================

/// A socket that is bound and can accept incoming connections.
#[derive(Debug)]
pub enum SocketListener {
    /// TCP socket.
    Tcp {
        /// TCP listener.
        listener: TcpListener,
        /// Socket address.
        addr: SocketAddr,
    },
    /// Unix socket.
    #[cfg(unix)]
    Unix {
        /// Unix listener.
        listener: UnixListener,
        /// Socket path.
        path: String,
    },
}

//==================================================================================================
// Implementations
//==================================================================================================

impl SocketListener {
    ///
    /// # Description
    ///
    /// Returns the actual locally-bound address as a string.
    ///
    /// For TCP sockets, this returns the IP:port address (which may differ from the
    /// requested address if port 0 was used for auto-assignment).
    /// For Unix sockets, this returns the socket path.
    ///
    pub fn local_addr_string(&self) -> String {
        match self {
            SocketListener::Tcp { addr, .. } => addr.to_string(),
            #[cfg(unix)]
            SocketListener::Unix { path, .. } => path.clone(),
        }
    }

    ///
    /// # Description
    ///
    /// Accepts an incoming connection.
    ///
    /// # Returns
    ///
    /// This function returns a future that, when resolved, yields either:
    /// - On Success: A socket stream representing the accepted connection.
    /// - On Failure: An error value.
    ///
    pub async fn accept(&self) -> Result<SocketStream> {
        // Match socket type.
        match self {
            // TCP socket.
            SocketListener::Tcp {
                listener,
                addr: _addr,
            } => {
                let (stream, _sockaddr): (TcpStream, std::net::SocketAddr) =
                    match listener.accept().await {
                        Ok(res) => res,
                        Err(error) => {
                            let reason: String = format!("accept(): {error}");
                            error!("accept(): {reason}");
                            return Err(Error::new(error.kind(), reason));
                        },
                    };

                Ok(SocketStream::Tcp(stream))
            },
            // Unix socket.
            #[cfg(unix)]
            SocketListener::Unix {
                listener,
                path: _path,
            } => {
                let (stream, _sockaddr): (UnixStream, ::tokio::net::unix::SocketAddr) =
                    match listener.accept().await {
                        Ok(res) => res,
                        Err(error) => {
                            let reason: String = format!("accept(): {error}");
                            error!("accept(): {reason}");
                            return Err(Error::new(error.kind(), reason));
                        },
                    };
                Ok(SocketStream::Unix(stream))
            },
        }
    }
}

impl Drop for SocketListener {
    fn drop(&mut self) {
        trace!("drop(): {:?}", self);
        match self {
            SocketListener::Tcp {
                listener: _,
                addr: _,
            } => {},
            #[cfg(unix)]
            SocketListener::Unix { listener: _, path } => {
                // Remove underlying socket file, because dropping the listener just closes the file
                // descriptor.
                if let Err(error) = ::std::fs::remove_file(path.clone()) {
                    error!("drop(): {error}")
                }
            },
        }
    }
}
