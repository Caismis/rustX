//! The default credential-free HTTP pool is shared across provider adapters.
//! Endpoints, credentials and request policy remain on each adapter/request.
use std::sync::LazyLock;

pub fn default_client() -> reqwest::Client {
    static CLIENT: LazyLock<reqwest::Client> = LazyLock::new(reqwest::Client::new);
    CLIENT.clone()
}
