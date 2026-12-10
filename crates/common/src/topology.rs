//! The distributed database topology (regions → realms → nodes), loaded from `topology.toml`.
//!
//! Every service and tool reads the same file, so there is one place that says which database
//! holds which fragment (Part 1 Table 3).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// One PostgreSQL node (a primary, standby or replica).
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct Node {
    /// Compose service name; the host name inside the Docker network.
    pub service: String,
    /// Port published on the Docker host.
    pub port: u16,
    /// Database name on that node.
    pub db: String,
}

/// The global layer: the account database and its synchronous standby.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Global {
    pub primary: Node,
    pub standby: Node,
}

/// A realm: one game world with its own database cluster.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Realm {
    /// Lowercase id, also the value pinned in every realm-fragmented table (`realm_id`).
    pub id: String,
    pub name: String,
    /// `normal`, `pvp` or `roleplay`.
    pub kind: String,
    pub primary: Node,
    pub standby: Node,
    pub replica: Node,
}

/// A region: a game-server cluster, its realms and its logical replica of the global profile tables.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Region {
    pub id: String,
    pub name: String,
    /// Port of this region's game server on the host.
    pub game_server_port: u16,
    /// Regional read replica of the global DB (logical subscriber of `profile_pub`).
    pub replica: Node,
    #[serde(rename = "realm")]
    pub realms: Vec<Realm>,
}

/// The whole topology.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Topology {
    pub global: Global,
    #[serde(rename = "region")]
    pub regions: Vec<Region>,
}

/// How a process reaches the database nodes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Network {
    /// Inside the Docker network: host = service name, port 5432.
    Docker,
    /// From the Docker host (or another machine): the given host name and the published port.
    Host(String),
}

impl Network {
    /// Picks the network mode from the environment.
    ///
    /// **Inputs:** env `WOAH_DB_NETWORK` (`docker` selects [`Network::Docker`]) and
    /// `WOAH_DB_HOST` (host name for [`Network::Host`], default `localhost`).
    /// **Output:** the selected [`Network`].
    pub fn from_env() -> Network {
        match std::env::var("WOAH_DB_NETWORK").as_deref() {
            Ok("docker") => Network::Docker,
            _ => {
                Network::Host(std::env::var("WOAH_DB_HOST").unwrap_or_else(|_| "localhost".into()))
            }
        }
    }
}

impl Node {
    /// Builds a PostgreSQL connection URL for this node.
    ///
    /// **Inputs:** `net` – how to reach the node; `password` – password of the `postgres` user.
    /// **Output:** a URL like `postgres://postgres:pw@localhost:5511/silverpine`.
    pub fn url(&self, net: &Network, password: &str) -> String {
        let (host, port) = match net {
            Network::Docker => (self.service.as_str(), 5432),
            Network::Host(h) => (h.as_str(), self.port),
        };
        format!("postgres://postgres:{password}@{host}:{port}/{}", self.db)
    }

    /// Builds the URL using [`Network::from_env`] and the `POSTGRES_PASSWORD` env var
    /// (default `woah_dev`, the documented dev password).
    ///
    /// **Inputs:** none besides the environment. **Output:** the connection URL.
    pub fn url_from_env(&self) -> String {
        let password = std::env::var("POSTGRES_PASSWORD").unwrap_or_else(|_| "woah_dev".into());
        self.url(&Network::from_env(), &password)
    }
}

/// Errors from loading the topology.
#[derive(Debug, thiserror::Error)]
pub enum TopologyError {
    #[error("cannot read {path}: {source}")]
    Read {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("invalid topology file {path}: {source}")]
    Parse {
        path: PathBuf,
        source: toml::de::Error,
    },
    #[error("invalid topology: {0}")]
    Invalid(String),
}

impl Topology {
    /// Parses and validates a topology from TOML text.
    ///
    /// **Inputs:** `text` – contents of a topology file.
    /// **Output:** the [`Topology`].
    /// **Errors:** [`TopologyError::Parse`] on bad TOML, [`TopologyError::Invalid`] when realm or
    /// region ids repeat or a region has no realms.
    pub fn parse(text: &str) -> Result<Topology, TopologyError> {
        let topo: Topology = toml::from_str(text).map_err(|source| TopologyError::Parse {
            path: PathBuf::from("<text>"),
            source,
        })?;
        topo.validate()?;
        Ok(topo)
    }

    /// Loads the topology from a file.
    ///
    /// **Inputs:** `path` – path to a TOML file.
    /// **Output:** the [`Topology`]. **Errors:** see [`Topology::parse`], plus [`TopologyError::Read`].
    pub fn load(path: &Path) -> Result<Topology, TopologyError> {
        let text = std::fs::read_to_string(path).map_err(|source| TopologyError::Read {
            path: path.to_owned(),
            source,
        })?;
        let topo: Topology = toml::from_str(&text).map_err(|source| TopologyError::Parse {
            path: path.to_owned(),
            source,
        })?;
        topo.validate()?;
        Ok(topo)
    }

    /// Loads the topology from `WOAH_TOPOLOGY` if set, otherwise from `topology.toml` in the
    /// current directory or any parent (so tools and tests work from inside the workspace).
    ///
    /// **Inputs:** none besides the environment and file system.
    /// **Output:** the [`Topology`]. **Errors:** see [`Topology::load`].
    pub fn load_default() -> Result<Topology, TopologyError> {
        if let Ok(p) = std::env::var("WOAH_TOPOLOGY") {
            return Topology::load(Path::new(&p));
        }
        let mut dir = std::env::current_dir().map_err(|source| TopologyError::Read {
            path: PathBuf::from("."),
            source,
        })?;
        loop {
            let candidate = dir.join("topology.toml");
            if candidate.is_file() {
                return Topology::load(&candidate);
            }
            if !dir.pop() {
                return Topology::load(Path::new("topology.toml"));
            }
        }
    }

    /// Checks that region and realm ids are unique and that every region has a realm.
    ///
    /// **Inputs:** `self`. **Output:** `Ok(())` or [`TopologyError::Invalid`].
    fn validate(&self) -> Result<(), TopologyError> {
        let mut seen = std::collections::HashSet::new();
        for region in &self.regions {
            if !seen.insert(region.id.clone()) {
                return Err(TopologyError::Invalid(format!(
                    "duplicate region id {}",
                    region.id
                )));
            }
            if region.realms.is_empty() {
                return Err(TopologyError::Invalid(format!(
                    "region {} has no realms",
                    region.id
                )));
            }
            for realm in &region.realms {
                if !seen.insert(realm.id.clone()) {
                    return Err(TopologyError::Invalid(format!("duplicate id {}", realm.id)));
                }
            }
        }
        Ok(())
    }

    /// Iterates over every realm together with the region it belongs to.
    ///
    /// **Inputs:** `self`. **Output:** an iterator of `(&Region, &Realm)` in file order.
    pub fn realms(&self) -> impl Iterator<Item = (&Region, &Realm)> {
        self.regions
            .iter()
            .flat_map(|r| r.realms.iter().map(move |realm| (r, realm)))
    }

    /// Finds a realm by id.
    ///
    /// **Inputs:** `id` – realm id, e.g. `silverpine`.
    /// **Output:** `Some((region, realm))`, or `None` if no realm has that id.
    pub fn realm(&self, id: &str) -> Option<(&Region, &Realm)> {
        self.realms().find(|(_, realm)| realm.id == id)
    }

    /// Finds a region by id.
    ///
    /// **Inputs:** `id` – region id, e.g. `eu`. **Output:** the region, or `None`.
    pub fn region(&self, id: &str) -> Option<&Region> {
        self.regions.iter().find(|r| r.id == id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns the repo's real topology file as text.
    fn repo_topology() -> String {
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../topology.toml"))
            .unwrap()
    }

    /// The repo's topology.toml parses into the 2 regions and 3 realms of SPEC Assumption 2.
    #[test]
    fn parses_the_repo_topology() {
        let t = Topology::parse(&repo_topology()).unwrap();
        let ids: Vec<_> = t
            .realms()
            .map(|(r, realm)| (r.id.as_str(), realm.id.as_str()))
            .collect();
        assert_eq!(
            ids,
            [
                ("eu", "silverpine"),
                ("eu", "ironhollow"),
                ("na", "stonebrook")
            ]
        );
        assert_eq!(t.global.primary.port, 5401);
        assert_eq!(t.region("na").unwrap().replica.service, "global-replica-na");
    }

    /// Connection URLs use the service name inside Docker and the published port outside.
    #[test]
    fn builds_urls_for_both_networks() {
        let t = Topology::parse(&repo_topology()).unwrap();
        let (_, sp) = t.realm("silverpine").unwrap();
        assert_eq!(
            sp.primary.url(&Network::Docker, "pw"),
            "postgres://postgres:pw@silverpine-primary:5432/silverpine"
        );
        assert_eq!(
            sp.replica.url(&Network::Host("10.0.0.5".into()), "pw"),
            "postgres://postgres:pw@10.0.0.5:5513/silverpine"
        );
    }

    /// A topology with a repeated realm id is rejected.
    #[test]
    fn rejects_duplicate_realm_ids() {
        let text = repo_topology().replace("id = \"ironhollow\"", "id = \"silverpine\"");
        assert!(matches!(
            Topology::parse(&text),
            Err(TopologyError::Invalid(_))
        ));
    }

    /// Looking up a realm that is not in the topology gives None.
    #[test]
    fn unknown_realm_is_none() {
        let t = Topology::parse(&repo_topology()).unwrap();
        assert!(t.realm("redcliff").is_none());
    }
}
