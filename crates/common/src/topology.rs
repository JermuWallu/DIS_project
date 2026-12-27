//! The distributed database topology (regions → realms → nodes), loaded from `topology.toml`.
//!
//! Every service and tool reads the same file, so there is one place that says which database
//! holds which fragment (Part 1 Table 3).

use std::collections::BTreeMap;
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
    /// The site (machine) the node runs on: `global`, or the id of its region.
    /// Not in the file: derived from where the node is listed.
    #[serde(skip)]
    pub site: String,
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
    /// Inside the Docker network of site `here`: nodes on this site by service name and port
    /// 5432, nodes on another site by that site's host (from `hosts`) and the published port.
    /// A site without a host is treated as local.
    Sites {
        here: String,
        hosts: BTreeMap<String, String>,
    },
}

/// Parses `WOAH_SITES` text such as `global=192.168.1.61,eu=192.168.1.62` into site → host.
///
/// **Inputs:** `text` – comma-separated `site=host` pairs.
/// **Output:** the map; pairs without `=`, a site or a host are skipped.
pub fn parse_sites(text: &str) -> BTreeMap<String, String> {
    text.split(',')
        .filter_map(|pair| {
            let (site, host) = pair.split_once('=')?;
            let (site, host) = (site.trim(), host.trim());
            (!site.is_empty() && !host.is_empty()).then(|| (site.to_owned(), host.to_owned()))
        })
        .collect()
}

impl Network {
    /// Picks the network mode from the environment.
    ///
    /// **Inputs:** env `WOAH_DB_NETWORK` (`docker` selects [`Network::Docker`], or
    /// [`Network::Sites`] when `WOAH_SITE` names this site and `WOAH_SITES` lists the hosts) and
    /// `WOAH_DB_HOST` (host name for [`Network::Host`], default `localhost`).
    /// **Output:** the selected [`Network`].
    pub fn from_env() -> Network {
        let here = std::env::var("WOAH_SITE").unwrap_or_default();
        match std::env::var("WOAH_DB_NETWORK").as_deref() {
            Ok("docker") if !here.trim().is_empty() => Network::Sites {
                here: here.trim().to_owned(),
                hosts: parse_sites(&std::env::var("WOAH_SITES").unwrap_or_default()),
            },
            Ok("docker") => Network::Docker,
            _ => {
                Network::Host(std::env::var("WOAH_DB_HOST").unwrap_or_else(|_| "localhost".into()))
            }
        }
    }
}

impl Network {
    /// The host other machines use to reach `site` (only known with [`Network::Sites`]).
    ///
    /// **Inputs:** `site` – e.g. `eu`. **Output:** the host, or `None`.
    pub fn site_host(&self, site: &str) -> Option<&str> {
        match self {
            Network::Sites { hosts, .. } => hosts.get(site).map(String::as_str),
            _ => None,
        }
    }
}

impl Node {
    /// Where the node can be reached.
    ///
    /// **Inputs:** `net` – how to reach it. **Output:** host and port.
    pub fn address<'a>(&'a self, net: &'a Network) -> (&'a str, u16) {
        match net {
            Network::Docker => (&self.service, 5432),
            Network::Host(h) => (h, self.port),
            Network::Sites { here, hosts } => match hosts.get(&self.site) {
                Some(h) if self.site != *here => (h, self.port),
                _ => (&self.service, 5432),
            },
        }
    }

    /// Builds a PostgreSQL connection URL for this node.
    ///
    /// **Inputs:** `net` – how to reach the node; `password` – password of the `postgres` user.
    /// **Output:** a URL like `postgres://postgres:pw@localhost:5511/silverpine`.
    pub fn url(&self, net: &Network, password: &str) -> String {
        let (host, port) = self.address(net);
        format!("postgres://postgres:{password}@{host}:{port}/{}", self.db)
    }

    /// Builds the URL using [`Network::from_env`] and [`password_from_env`].
    ///
    /// **Inputs:** none besides the environment. **Output:** the connection URL.
    pub fn url_from_env(&self) -> String {
        self.url(&Network::from_env(), &password_from_env())
    }
}

/// The password of the `postgres` user, from `POSTGRES_PASSWORD` (default `woah_dev`, the documented
/// dev password). **Inputs:** the environment. **Output:** the password.
pub fn password_from_env() -> String {
    std::env::var("POSTGRES_PASSWORD").unwrap_or_else(|_| "woah_dev".into())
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
        let mut topo: Topology = toml::from_str(text).map_err(|source| TopologyError::Parse {
            path: PathBuf::from("<text>"),
            source,
        })?;
        topo.validate()?;
        topo.assign_sites();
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
        let mut topo: Topology = toml::from_str(&text).map_err(|source| TopologyError::Parse {
            path: path.to_owned(),
            source,
        })?;
        topo.validate()?;
        topo.assign_sites();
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

    /// Tags every node with its site: `global` for the global layer, the region id otherwise.
    ///
    /// **Inputs:** `self`. **Output:** none (sets [`Node::site`]).
    fn assign_sites(&mut self) {
        for n in [&mut self.global.primary, &mut self.global.standby] {
            n.site = "global".into();
        }
        for region in &mut self.regions {
            region.replica.site = region.id.clone();
            for realm in &mut region.realms {
                for n in [&mut realm.primary, &mut realm.standby, &mut realm.replica] {
                    n.site = region.id.clone();
                }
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

    /// Every node is tagged with its site: `global` for the global layer, the region id otherwise.
    #[test]
    fn nodes_know_their_site() {
        let t = Topology::parse(&repo_topology()).unwrap();
        assert_eq!(t.global.primary.site, "global");
        assert_eq!(t.global.standby.site, "global");
        assert_eq!(t.region("eu").unwrap().replica.site, "eu");
        let (_, sp) = t.realm("silverpine").unwrap();
        assert_eq!(
            [&sp.primary.site, &sp.standby.site, &sp.replica.site],
            ["eu", "eu", "eu"]
        );
        assert_eq!(t.realm("stonebrook").unwrap().1.primary.site, "na");
    }

    /// `WOAH_SITES` text becomes a site → host map; malformed pairs are skipped.
    #[test]
    fn parses_site_hosts() {
        let m = parse_sites(" global=192.168.1.61, eu=192.168.1.62 ,na=192.168.1.63,bad,=x,y=");
        assert_eq!(m.len(), 3);
        assert_eq!(m["global"], "192.168.1.61");
        assert_eq!(m["eu"], "192.168.1.62");
        assert_eq!(m["na"], "192.168.1.63");
    }

    /// With sites, a node on this site is reached inside Docker, a node on another site by that
    /// site's host and the published port, and a site without a host counts as local.
    #[test]
    fn builds_urls_across_sites() {
        let t = Topology::parse(&repo_topology()).unwrap();
        let net = Network::Sites {
            here: "eu".into(),
            hosts: parse_sites("global=192.168.1.61,eu=192.168.1.62"),
        };
        let (_, sp) = t.realm("silverpine").unwrap();
        assert_eq!(
            sp.primary.url(&net, "pw"),
            "postgres://postgres:pw@silverpine-primary:5432/silverpine"
        );
        assert_eq!(
            t.global.primary.url(&net, "pw"),
            "postgres://postgres:pw@192.168.1.61:5401/global"
        );
        assert_eq!(
            t.realm("stonebrook").unwrap().1.primary.url(&net, "pw"),
            "postgres://postgres:pw@stonebrook-primary:5432/stonebrook"
        );
        assert_eq!(net.site_host("global"), Some("192.168.1.61"));
        assert_eq!(net.site_host("na"), None);
        assert_eq!(Network::Docker.site_host("eu"), None);
    }

    /// Looking up a realm that is not in the topology gives None.
    #[test]
    fn unknown_realm_is_none() {
        let t = Topology::parse(&repo_topology()).unwrap();
        assert!(t.realm("redcliff").is_none());
    }
}
