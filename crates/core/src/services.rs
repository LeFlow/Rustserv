//! Assemblage de la pile : choisit les versions installées, génère les
//! configurations (gabarits), les valide (`nginx -t`, `httpd -t`) et produit
//! les [`ServiceSpec`] à confier au superviseur.
//!
//! Identifiants de service : `nginx`, `apache`, `php-<version>#<n>`, et pour les bases
//! `mariadb`, `mysql`, `postgresql` (instance par défaut) ou `<moteur>-<branche>`.

use crate::catalog::{version, InstalledPackage};
use crate::db::Moteur;
use crate::error::{Error, Result};
use crate::paths::{slash, Paths};
use crate::php::{self, pool_ports};
use crate::process::{ServiceSpec, StopStrategy};
use crate::settings::{Settings, WebServer};
use crate::{platform, sites, templates};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const NGINX: &str = "nginx";
pub const APACHE: &str = "apache";
pub const MARIADB: &str = "mariadb";
pub const MAILPIT: &str = "mailpit";
pub const MYSQL: &str = "mysql";
pub const POSTGRESQL: &str = "postgresql";

/// Identifiant du n-ième processus du pool d'une version de PHP.
pub fn php_service_id(version: &str, n: usize) -> String {
    format!("php-{version}#{n}")
}

/// Nom d'upstream nginx / balancer Apache pour une version de PHP.
pub fn upstream_name(version: &str) -> String {
    format!("php_{}", version.replace('.', "_"))
}

#[derive(Debug, Serialize)]
struct Upstream {
    name: String,
    ports: Vec<u16>,
}

#[derive(Debug, Serialize)]
struct SiteCtx {
    name: String,
    /// Nom réel du dossier (casse d'origine) pour l'accès http://localhost/<dossier>/.
    dir_name: String,
    dir: String,
    host: String,
    root: String,
    upstream: String,
    php_version: String,
    /// Certificat HTTPS (absent si le HTTPS n'est pas activé).
    cert: Option<CertCtx>,
    /// Configuration personnalisée du site (voir [`crate::site_config`]).
    perso: Perso,
}

/// Fichier de configuration personnalisée inclus dans un bloc serveur.
#[derive(Debug, Serialize, Default)]
struct Perso {
    /// Chemin du fichier (vide : aucun).
    fichier: String,
    /// Le fichier définit son propre `location /` (nginx) : ne pas écrire le nôtre.
    location_racine: bool,
}

impl Perso {
    fn charger(paths: &Paths, serveur: WebServer, site: &str) -> Self {
        let Some(p) = crate::site_config::existant(paths, serveur, site) else {
            return Self::default();
        };
        let texte = std::fs::read_to_string(&p).unwrap_or_default();
        Self { fichier: slash(&p), location_racine: crate::site_config::remplace_location_racine(&texte) }
    }
}

#[derive(Debug, Serialize)]
struct CertCtx {
    cert: String,
    key: String,
}

impl From<crate::ssl::SiteCert> for CertCtx {
    fn from(c: crate::ssl::SiteCert) -> Self {
        Self { cert: slash(&c.cert), key: slash(&c.key) }
    }
}

/// Contexte commun aux gabarits nginx et Apache.
#[derive(Debug, Serialize)]
struct WebContext {
    server_dir: String,
    www: String,
    logs: String,
    tmp: String,
    http_port: u16,
    https_port: u16,
    /// Préfixes d'adresse d'écoute (`127.0.0.1:`, `[::1]:`), ou `[""]` (toutes les
    /// interfaces) si l'accès depuis le réseau est autorisé. Voir [`adresses_ecoute`].
    listen: Vec<String>,
    upstreams: Vec<Upstream>,
    /// Upstream PHP du site par défaut (localhost) ; vide si PHP non installé.
    default_upstream: String,
    sites: Vec<SiteCtx>,
    /// Dossier du lanceur Adminer (etc/adminer) si Adminer est installé, sinon vide.
    adminer_dir: String,
    /// HTTPS actif (autorité locale créée).
    https: bool,
    localhost_cert: Option<CertCtx>,
    /// Configuration personnalisée de la page d'accueil (localhost).
    accueil_perso: Perso,
}

/// Adresses sur lesquelles nginx/Apache écoutent. Par défaut, uniquement la boucle locale :
/// les sites (et donc leur code PHP) ne sont pas joignables depuis les autres appareils du
/// réseau (Wi-Fi public…). `::1` n'est ajouté que si IPv6 est disponible, sinon le serveur
/// web refuserait de démarrer.
fn adresses_ecoute(acces_reseau: bool, ipv6: bool) -> Vec<String> {
    if acces_reseau {
        return vec![String::new()];
    }
    let mut v = vec!["127.0.0.1:".to_string()];
    if ipv6 {
        v.push("[::1]:".into());
    }
    v
}

/// IPv6 local utilisable (désactivé sur certains postes).
fn platform_ipv6_local() -> bool {
    std::net::TcpListener::bind("[::1]:0").is_ok()
}

pub struct Stack<'a> {
    pub paths: &'a Paths,
    pub settings: &'a Settings,
    pub installed: &'a [InstalledPackage],
}

impl<'a> Stack<'a> {
    pub fn new(paths: &'a Paths, settings: &'a Settings, installed: &'a [InstalledPackage]) -> Self {
        Self { paths, settings, installed }
    }

    /// Version demandée si installée, sinon la plus récente installée.
    pub fn pick(&self, package: &str, wanted: Option<&str>) -> Result<&'a InstalledPackage> {
        let candidats = self.installed.iter().filter(|p| p.package == package);
        if let Some(w) = wanted {
            if let Some(p) = self.installed.iter().find(|p| p.package == package && p.version == w) {
                return Ok(p);
            }
            tracing::warn!(package, version = w, "version choisie absente, utilisation de la plus récente");
        }
        // Bases de données : chaque branche a son propre dossier de données. Installer une nouvelle
        // branche ne doit pas faire basculer silencieusement sur une base VIDE : on garde la
        // version la plus récente dont le dossier de données existe déjà.
        // Une branche choisie **explicitement** pour certains sites (instance secondaire) ne
        // devient pas la version par défaut : sinon, attribuer MariaDB 13.0 à un site ferait
        // basculer tous les autres sites vers une base où leurs données n'existent pas.
        if let Some(m) = Moteur::depuis_paquet(package) {
            let secondaires: std::collections::HashSet<String> = self
                .settings
                .site_db
                .keys()
                .chain(self.settings.site_mariadb.keys())
                .filter_map(|site| self.settings.choix_base(site))
                .filter(|c| c.moteur == m)
                .map(|c| c.branche)
                .collect();
            let avec_donnees: Vec<&InstalledPackage> =
                self.installed.iter().filter(|p| p.package == package && m.donnees_initialisees(&self.db_datadir(p))).collect();
            let plus_recente = |v: &mut dyn Iterator<Item = &&'a InstalledPackage>| v.max_by(|a, b| version::cmp(&a.version, &b.version)).copied();
            if let Some(p) = plus_recente(&mut avec_donnees.iter().filter(|p| !secondaires.contains(&m.branche(&p.version))))
                .or_else(|| plus_recente(&mut avec_donnees.iter()))
            {
                return Ok(p);
            }
        }
        candidats
            .max_by(|a, b| version::cmp(&a.version, &b.version))
            .ok_or_else(|| Error::AucuneVersion { id: package.into() })
    }

    /// Versions de PHP installées.
    pub fn php_installed(&self) -> impl Iterator<Item = &'a InstalledPackage> + 'a {
        self.installed.iter().filter(|p| p.package == "php")
    }

    /// Version **active** d'une branche : la version épinglée si elle est installée,
    /// sinon la plus récente installée de la branche.
    /// Une seule version par branche tourne à la fois (les ports dépendent de la branche).
    pub fn php_for_branch(&self, branch: &str) -> Option<&'a InstalledPackage> {
        let dans_branche = || self.php_installed().filter(move |p| version::branch(&p.version) == branch);
        if let Some(pin) = self.settings.php_pins.get(branch) {
            if let Some(p) = dans_branche().find(|p| &p.version == pin) {
                return Some(p);
            }
        }
        dans_branche().max_by(|a, b| version::cmp(&a.version, &b.version))
    }

    /// Résout un choix « 8.3 » ou « 8.3.37 » vers la version active de la branche.
    pub fn resolve_php(&self, choix: &str) -> Option<&'a InstalledPackage> {
        self.php_for_branch(&version::branch(choix))
    }

    /// PHP par défaut (None si aucun PHP installé : le serveur web sert alors du statique).
    pub fn default_php(&self) -> Option<&'a InstalledPackage> {
        self.settings
            .versions
            .php
            .as_deref()
            .and_then(|c| self.resolve_php(c))
            .or_else(|| self.php_installed().max_by(|a, b| version::cmp(&a.version, &b.version)))
            .and_then(|p| self.php_for_branch(&version::branch(&p.version)))
    }

    /// PHP d'un site : son choix s'il est installé, sinon le PHP par défaut.
    pub fn site_php(&self, site: &str) -> Option<&'a InstalledPackage> {
        self.settings.site_php.get(site).and_then(|c| self.resolve_php(c)).or_else(|| self.default_php())
    }

    /// Versions de PHP nécessaires : la version par défaut + celles des sites existants.
    pub fn php_needed(&self) -> Vec<&'a InstalledPackage> {
        let mut v: Vec<&InstalledPackage> = self.default_php().into_iter().collect();
        if let Ok(sites) = sites::discover(self.paths, &self.settings.tld) {
            for s in sites {
                if let Some(p) = self.site_php(&s.name) {
                    if !v.iter().any(|x| x.version == p.version) {
                        v.push(p);
                    }
                }
            }
        }
        v.sort_by(|a, b| version::cmp(&b.version, &a.version));
        v
    }

    /// Identifiants de tous les processus php-cgi nécessaires.
    pub fn php_service_ids(&self) -> Vec<String> {
        self.php_needed()
            .iter()
            .flat_map(|p| (0..self.settings.php_pool_size as usize).map(move |n| php_service_id(&p.version, n)))
            .collect()
    }

    /// Specs du pool php-cgi d'une version (php.ini créé au besoin).
    pub fn php_specs(&self, php: &InstalledPackage) -> Result<Vec<ServiceSpec>> {
        let ini = php::ensure_php_ini(self.paths, &php.path, &php.version, self.settings)?;
        let exe = php.path.join(platform::exe_name("php-cgi"));
        // Le dossier PHP en tête du PATH : les DLL dépendantes (libssl, libsodium…) y sont.
        let path_env = format!("{};{}", php.path.display(), std::env::var("PATH").unwrap_or_default());
        Ok(pool_ports(&php.version, self.settings.php_pool_size)
            .into_iter()
            .enumerate()
            .map(|(n, port)| {
                let mut s = ServiceSpec::new(
                    php_service_id(&php.version, n),
                    &exe,
                    self.paths.logs().join(format!("php-{}-cgi.log", php.version)),
                );
                s.args = vec!["-b".into(), format!("127.0.0.1:{port}"), "-c".into(), ini.display().to_string()];
                s.env = vec![
                    // Par défaut php-cgi s'arrête après 500 requêtes : on désactive cette limite.
                    ("PHP_FCGI_MAX_REQUESTS".into(), "0".into()),
                    ("PHPRC".into(), ini.parent().unwrap().display().to_string()),
                    ("PATH".into(), path_env.clone()),
                ];
                s.ports = vec![port];
                s.stop = StopStrategy::Kill;
                s
            })
            .collect())
    }

    fn web_context(&self, server: &InstalledPackage) -> Result<WebContext> {
        let phps = self.php_needed();
        let upstreams = phps
            .iter()
            .map(|p| Upstream { name: upstream_name(&p.version), ports: pool_ports(&p.version, self.settings.php_pool_size) })
            .collect();
        let default = self.default_php();
        // HTTPS dès que l'autorité locale existe : certificats créés ou renouvelés au besoin.
        let ca = crate::ssl::load_ca(self.paths)?;
        let cert_pour = |host: &str| -> Result<Option<CertCtx>> {
            match &ca {
                Some(ca) => Ok(Some(crate::ssl::ensure_site_cert(self.paths, ca, host)?.into())),
                None => Ok(None),
            }
        };
        let localhost_cert = cert_pour("localhost")?;
        let serveur = if server.package == "apache" { WebServer::Apache } else { WebServer::Nginx };
        let sites = sites::discover(self.paths, &self.settings.tld)?
            .into_iter()
            .filter_map(|s| {
                let php = self.site_php(&s.name)?;
                let cert = match cert_pour(&s.host) {
                    Ok(c) => c,
                    Err(e) => return Some(Err(e)),
                };
                let perso = Perso::charger(self.paths, serveur, &s.name);
                Some(Ok(SiteCtx {
                    perso,
                    cert,
                    dir_name: s.dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
                    dir: slash(&s.dir),
                    name: s.name,
                    host: s.host,
                    root: slash(&s.root),
                    upstream: upstream_name(&php.version),
                    php_version: php.version.clone(),
                }))
            })
            .collect::<Result<Vec<_>>>()?;
        let adminer_dir = self.prepare_adminer()?.map(|d| slash(&d)).unwrap_or_default();
        Ok(WebContext {
            accueil_perso: Perso::charger(self.paths, serveur, crate::site_config::LOCALHOST),
            adminer_dir,
            https: localhost_cert.is_some(),
            localhost_cert,
            server_dir: slash(&server.path),
            www: slash(&self.paths.www()),
            logs: slash(&self.paths.logs()),
            tmp: slash(&self.paths.tmp()),
            http_port: self.settings.ports.http,
            https_port: self.settings.ports.https,
            listen: adresses_ecoute(self.settings.acces_reseau, platform_ipv6_local()),
            upstreams,
            default_upstream: default.map(|p| upstream_name(&p.version)).unwrap_or_default(),
            sites,
        })
    }

    /// Génère `etc/adminer/index.php` (connexion automatique au MariaDB local) si
    /// Adminer est installé. Renvoie le dossier à servir sous /adminer/.
    pub fn prepare_adminer(&self) -> Result<Option<PathBuf>> {
        let Ok(pkg) = self.pick("adminer", None) else { return Ok(None) };
        let dir = self.paths.etc().join("adminer");
        let ctx = serde_json::json!({
            "port": self.settings.ports.mariadb,
            "adminer_php": slash(&pkg.path.join("adminer.php")),
        });
        write(&dir.join("index.php"), &templates::render(self.paths, templates::ADMINER_PHP, ctx)?)?;
        Ok(Some(dir))
    }

    /// Ports du serveur web : HTTP, plus HTTPS si l'autorité locale existe.
    pub fn web_ports(&self) -> Result<Vec<u16>> {
        let mut v = vec![self.settings.ports.http];
        if crate::ssl::load_ca(self.paths)?.is_some() {
            v.push(self.settings.ports.https);
        }
        Ok(v)
    }

    /// Serveur web choisi dans les réglages.
    pub fn web_server(&self) -> Result<ServiceSpec> {
        match self.settings.web_server {
            WebServer::Nginx => self.nginx(),
            WebServer::Apache => self.apache(),
        }
    }

    /// Génère `etc/nginx/nginx.conf`, le valide et renvoie la spec.
    pub fn nginx(&self) -> Result<ServiceSpec> {
        let pkg = self.pick("nginx", self.settings.versions.nginx.as_deref())?;
        let conf = self.paths.etc().join("nginx").join("nginx.conf");
        for d in ["client_body", "proxy", "fastcgi", "uwsgi", "scgi"] {
            mkdir(&self.paths.tmp().join("nginx").join(d))?;
        }
        mkdir(&self.paths.logs().join("sites"))?;
        write(&conf, &templates::render(self.paths, templates::NGINX_CONF, self.web_context(pkg)?)?)?;

        let exe = pkg.path.join(platform::exe_name("nginx"));
        // -p : préfixe = racine portable (nginx y cherche logs/ au démarrage).
        let base = vec!["-p".to_string(), format!("{}/", slash(self.paths.root())), "-c".into(), slash(&conf)];
        check_config(NGINX, &exe, &[base.clone(), vec!["-t".into()]].concat(), &pkg.path)?;

        let mut s = ServiceSpec::new(NGINX, &exe, self.paths.logs().join("nginx.log"));
        s.args = base.clone();
        s.cwd = pkg.path.clone();
        s.ports = self.web_ports()?;
        s.stop = StopStrategy::Command { program: exe, args: [base, vec!["-s".into(), "quit".into()]].concat() };
        s.stop_timeout = Duration::from_secs(5);
        Ok(s)
    }

    /// Mailpit : capture les e-mails envoyés par PHP (SMTP local) et les affiche dans une
    /// page web. Écoute uniquement sur 127.0.0.1 ; messages gardés dans `data/mailpit/`.
    /// Toute authentification SMTP est acceptée (une application réglée avec un identifiant
    /// SMTP fonctionne sans modification).
    pub fn mailpit(&self) -> Result<ServiceSpec> {
        let pkg = self.pick(MAILPIT, None)?;
        let data = self.paths.data().join("mailpit");
        mkdir(&data)?;
        let p = &self.settings.ports;
        let exe = pkg.path.join(platform::exe_name("mailpit"));
        let mut s = ServiceSpec::new(MAILPIT, &exe, self.paths.logs().join("mailpit.log"));
        s.args = vec![
            "--listen".into(),
            format!("127.0.0.1:{}", p.mail_web),
            "--smtp".into(),
            format!("127.0.0.1:{}", p.smtp),
            "--database".into(),
            slash(&data.join("mailpit.db")),
            "--smtp-auth-accept-any".into(),
            "--smtp-auth-allow-insecure".into(),
            // Pas de recherche DNS inverse des clients (lenteurs sous Windows).
            "--smtp-disable-rdns".into(),
            // Protection contre le « DNS rebinding » : un site malveillant ne peut pas lire
            // les e-mails capturés en faisant pointer son nom vers 127.0.0.1.
            "--allowed-hosts".into(),
            "localhost,127.0.0.1".into(),
            // Pas de vérification de version en ligne ni de statistiques.
            "--disable-version-check".into(),
        ];
        s.cwd = pkg.path.clone();
        s.ports = vec![p.smtp, p.mail_web];
        Ok(s)
    }

    /// Génère `etc/apache/httpd.conf`, le valide et renvoie la spec.
    pub fn apache(&self) -> Result<ServiceSpec> {
        let pkg = self.pick("apache", self.settings.versions.apache.as_deref())?;
        let conf = self.paths.etc().join("apache").join("httpd.conf");
        mkdir(&self.paths.tmp().join("apache"))?;
        mkdir(&self.paths.logs().join("sites"))?;
        write(&conf, &templates::render(self.paths, templates::HTTPD_CONF, self.web_context(pkg)?)?)?;

        let exe = pkg.path.join("bin").join(platform::exe_name("httpd"));
        let base = vec!["-f".to_string(), slash(&conf)];
        check_config(APACHE, &exe, &[base.clone(), vec!["-t".into()]].concat(), &pkg.path)?;

        let mut s = ServiceSpec::new(APACHE, &exe, self.paths.logs().join("apache.log"));
        s.args = base;
        s.cwd = pkg.path.clone();
        s.ports = self.web_ports()?;
        // Apache (mode console Windows) surveille l'événement « ap<pid>_shutdown ».
        s.stop = StopStrategy::NamedEvent("ap{pid}_shutdown".into());
        Ok(s)
    }
}

impl<'a> Stack<'a> {
    // ------------------------------------------------------------ Bases de données
    //
    // MariaDB, MySQL et PostgreSQL : comme pour PHP, on raisonne par **branche** (« 11.4 »,
    // « 8.4 », « 17 ») : chaque branche a son dossier de données (`data/<moteur>-<branche>`),
    // son port et son service. L'instance **par défaut** d'un moteur garde le port des
    // réglages et le nom de service du moteur (« mariadb », « mysql », « postgresql »).

    /// Moteur d'un paquet installé.
    pub fn moteur_de(pkg: &InstalledPackage) -> Moteur {
        Moteur::depuis_paquet(&pkg.package).unwrap_or(Moteur::Mariadb)
    }

    fn branche(pkg: &InstalledPackage) -> String {
        Self::moteur_de(pkg).branche(&pkg.version)
    }

    /// Dossier de données : un par branche, car une montée de version majeure
    /// nécessite une migration (mariadb-upgrade, pg_upgrade…).
    pub fn db_datadir(&self, pkg: &InstalledPackage) -> PathBuf {
        self.paths.data().join(format!("{}-{}", pkg.package, Self::branche(pkg)))
    }

    pub fn mariadb_datadir(&self, pkg: &InstalledPackage) -> PathBuf {
        self.db_datadir(pkg)
    }

    fn version_voulue(&self, m: Moteur) -> Option<&'a str> {
        match m {
            Moteur::Mariadb => self.settings.versions.mariadb.as_deref(),
            Moteur::Mysql => self.settings.versions.mysql.as_deref(),
            Moteur::Postgresql => self.settings.versions.postgresql.as_deref(),
        }
    }

    fn port_defaut(&self, m: Moteur) -> u16 {
        match m {
            Moteur::Mariadb => self.settings.ports.mariadb,
            Moteur::Mysql => self.settings.ports.mysql,
            Moteur::Postgresql => self.settings.ports.postgresql,
        }
    }

    /// Version par défaut d'un moteur (celle qui contient les données si aucun choix explicite).
    pub fn default_db(&self, m: Moteur) -> Result<&'a InstalledPackage> {
        self.pick(m.paquet(), self.version_voulue(m))
    }

    pub fn default_mariadb(&self) -> Result<&'a InstalledPackage> {
        self.default_db(Moteur::Mariadb)
    }

    /// Version installée la plus récente d'une branche d'un moteur.
    pub fn db_for_branch(&self, m: Moteur, branch: &str) -> Option<&'a InstalledPackage> {
        self.installed
            .iter()
            .filter(|p| p.package == m.paquet() && m.branche(&p.version) == branch)
            .max_by(|a, b| version::cmp(&a.version, &b.version))
    }

    pub fn mariadb_for_branch(&self, branch: &str) -> Option<&'a InstalledPackage> {
        self.db_for_branch(Moteur::Mariadb, branch)
    }

    /// Base d'un site sans choix explicite : MariaDB par défaut (ou, à défaut, MySQL puis PostgreSQL).
    pub fn default_site_db(&self) -> Result<&'a InstalledPackage> {
        self.default_db(Moteur::Mariadb)
            .or_else(|_| self.default_db(Moteur::Mysql))
            .or_else(|_| self.default_db(Moteur::Postgresql))
    }

    /// Base de données d'un site : son choix s'il est installé, sinon la base par défaut.
    pub fn site_db(&self, site: &str) -> Result<&'a InstalledPackage> {
        match self.settings.choix_base(site).and_then(|c| self.db_for_branch(c.moteur, &c.branche)) {
            Some(p) => Ok(p),
            None => self.default_site_db(),
        }
    }

    fn est_defaut(&self, pkg: &InstalledPackage) -> bool {
        let m = Self::moteur_de(pkg);
        self.default_db(m).is_ok_and(|d| m.branche(&d.version) == m.branche(&pkg.version))
    }

    /// Port d'une instance : celui des réglages pour la version par défaut du moteur,
    /// sinon un port calculé ([`Moteur::port_secondaire`]).
    pub fn db_port(&self, pkg: &InstalledPackage) -> u16 {
        let m = Self::moteur_de(pkg);
        if self.est_defaut(pkg) {
            self.port_defaut(m)
        } else {
            m.port_secondaire(&pkg.version)
        }
    }

    /// Nom de l'instance (service, journaux, dossier temporaire) : « mysql » ou « mysql-8.0 ».
    pub fn db_instance(&self, pkg: &InstalledPackage) -> String {
        if self.est_defaut(pkg) {
            pkg.package.clone()
        } else {
            format!("{}-{}", pkg.package, Self::branche(pkg))
        }
    }

    /// Versions nécessaires d'un moteur : sa version par défaut (s'il est installé) +
    /// celles des sites existants qui l'utilisent.
    pub fn db_needed(&self, m: Moteur) -> Vec<&'a InstalledPackage> {
        let mut v: Vec<&InstalledPackage> = self.default_db(m).into_iter().collect();
        if let Ok(sites) = sites::discover(self.paths, &self.settings.tld) {
            for s in sites {
                if let Ok(p) = self.site_db(&s.name) {
                    if Self::moteur_de(p) == m && !v.iter().any(|x| Self::branche(x) == Self::branche(p)) {
                        v.push(p);
                    }
                }
            }
        }
        v
    }

    pub fn mariadb_needed(&self) -> Vec<&'a InstalledPackage> {
        self.db_needed(Moteur::Mariadb)
    }

    /// Client en ligne de commande : `mariadb.exe` / `mysql.exe`, ou `psql.exe`.
    pub fn db_client(&self, pkg: &InstalledPackage) -> Result<PathBuf> {
        let noms: &[&str] = if Self::moteur_de(pkg).famille_mysql() { &["mariadb", "mysql"] } else { &["psql"] };
        trouver_exe(&pkg.path.join("bin"), noms)
    }

    /// Spec de la MariaDB par défaut.
    pub fn mariadb(&self) -> Result<ServiceSpec> {
        self.db_spec(self.default_mariadb()?)
    }

    /// Specs de toutes les instances nécessaires d'un moteur.
    pub fn db_specs(&self, m: Moteur) -> Result<Vec<ServiceSpec>> {
        self.db_needed(m).into_iter().map(|p| self.db_spec(p)).collect()
    }

    pub fn mariadb_specs(&self) -> Result<Vec<ServiceSpec>> {
        self.db_specs(Moteur::Mariadb)
    }

    /// Spec d'une instance (dossier de données initialisé au premier lancement).
    pub fn db_spec(&self, pkg: &InstalledPackage) -> Result<ServiceSpec> {
        match Self::moteur_de(pkg) {
            Moteur::Mariadb => self.mariadb_spec(pkg),
            Moteur::Mysql => self.mysql_spec(pkg),
            Moteur::Postgresql => self.postgresql_spec(pkg),
        }
    }

    /// `etc/<moteur>/my.ini` (instance par défaut) ou `etc/<moteur>/my-<branche>.ini`.
    fn my_ini(&self, pkg: &InstalledPackage, instance: &str) -> PathBuf {
        let dir = self.paths.etc().join(&pkg.package);
        if instance == pkg.package {
            dir.join("my.ini")
        } else {
            dir.join(format!("my-{}.ini", Self::branche(pkg)))
        }
    }

    fn my_ini_ctx(&self, pkg: &InstalledPackage, instance: &str, datadir: &Path, port: u16) -> serde_json::Value {
        serde_json::json!({
            "instance": instance,
            "server_dir": slash(&pkg.path),
            "datadir": slash(datadir),
            "port": port,
            "logs": slash(&self.paths.logs()),
            "tmp": slash(&self.paths.tmp()),
        })
    }

    /// MariaDB : génère le my.ini, initialise les données (`mariadb-install-db`).
    pub fn mariadb_spec(&self, pkg: &InstalledPackage) -> Result<ServiceSpec> {
        let bin = pkg.path.join("bin");
        let datadir = self.db_datadir(pkg);
        let instance = self.db_instance(pkg);
        let port = self.db_port(pkg);
        let conf = self.my_ini(pkg, &instance);
        mkdir(&self.paths.tmp().join(&instance))?;
        // Exécutable serveur : « mariadbd » (récent) ou « mysqld » (anciennes versions).
        let server = trouver_exe(&bin, &["mariadbd", "mysqld"])?;
        if !Moteur::Mariadb.donnees_initialisees(&datadir) {
            let exe = trouver_exe(&bin, &["mariadb-install-db", "mysql_install_db"])?;
            let args = vec![format!("--datadir={}", datadir.display()), format!("--port={port}")];
            self.init_donnees(pkg, &exe, &args, &datadir)?;
        }
        write(&conf, &templates::render(self.paths, templates::MY_INI, self.my_ini_ctx(pkg, &instance, &datadir, port))?)?;

        let mut s = ServiceSpec::new(&instance, &server, self.paths.logs().join(format!("{instance}.log")));
        // --defaults-file doit être le premier argument.
        s.args = vec![format!("--defaults-file={}", slash(&conf))];
        s.cwd = pkg.path.clone();
        s.ports = vec![port];
        // mariadbd (Windows) surveille l'événement « MySQLShutdown<pid> » : arrêt propre,
        // indispensable pour ne pas abîmer les bases.
        s.stop = StopStrategy::NamedEvent("MySQLShutdown{pid}".into());
        s.stop_timeout = Duration::from_secs(30);
        s.start_timeout = Duration::from_secs(60);
        Ok(s)
    }

    /// MySQL : my.ini dédié (`mysql.ini.j2`), données initialisées par
    /// `mysqld --initialize-insecure` (root sans mot de passe), arrêt par `mysqladmin shutdown`.
    pub fn mysql_spec(&self, pkg: &InstalledPackage) -> Result<ServiceSpec> {
        let bin = pkg.path.join("bin");
        let datadir = self.db_datadir(pkg);
        let instance = self.db_instance(pkg);
        let port = self.db_port(pkg);
        let conf = self.my_ini(pkg, &instance);
        mkdir(&self.paths.tmp().join(&instance))?;
        let server = trouver_exe(&bin, &["mysqld"])?;
        if !Moteur::Mysql.donnees_initialisees(&datadir) {
            // `--initialize-insecure` ne crée que root@localhost ; avec skip-name-resolve, une
            // connexion TCP vient de « 127.0.0.1 » : on crée aussi root@127.0.0.1 et root@::1.
            let init = self.paths.tmp().join(&instance).join("init.sql");
            write(
                &init,
                "CREATE USER IF NOT EXISTS 'root'@'127.0.0.1' IDENTIFIED BY '';\n\
                 GRANT ALL PRIVILEGES ON *.* TO 'root'@'127.0.0.1' WITH GRANT OPTION;\n\
                 CREATE USER IF NOT EXISTS 'root'@'::1' IDENTIFIED BY '';\n\
                 GRANT ALL PRIVILEGES ON *.* TO 'root'@'::1' WITH GRANT OPTION;\n",
            )?;
            let args = vec![
                "--no-defaults".to_string(),
                "--initialize-insecure".into(),
                format!("--basedir={}", pkg.path.display()),
                format!("--datadir={}", datadir.display()),
                format!("--init-file={}", init.display()),
                "--console".into(),
            ];
            self.init_donnees(pkg, &server, &args, &datadir)?;
        }
        write(&conf, &templates::render(self.paths, templates::MYSQL_INI, self.my_ini_ctx(pkg, &instance, &datadir, port))?)?;

        let mut s = ServiceSpec::new(&instance, &server, self.paths.logs().join(format!("{instance}.log")));
        s.args = vec![format!("--defaults-file={}", slash(&conf))];
        s.cwd = pkg.path.clone();
        s.ports = vec![port];
        // MySQL 8+ (Windows) passe par un processus « moniteur » : l'événement d'arrêt ne
        // vise pas forcément le bon PID. `mysqladmin shutdown` arrête proprement le vrai serveur.
        let admin = trouver_exe(&bin, &["mysqladmin"])?;
        s.stop = StopStrategy::Command {
            program: admin,
            args: vec!["--no-defaults".into(), "--host=127.0.0.1".into(), format!("--port={port}"), "--user=root".into(), "shutdown".into()],
        };
        s.stop_timeout = Duration::from_secs(30);
        s.start_timeout = Duration::from_secs(90);
        Ok(s)
    }

    /// PostgreSQL : données initialisées par `initdb` (utilisateur `postgres`, accès local
    /// sans mot de passe, UTF-8), serveur `postgres` limité à 127.0.0.1, arrêt `pg_ctl stop`.
    pub fn postgresql_spec(&self, pkg: &InstalledPackage) -> Result<ServiceSpec> {
        let bin = pkg.path.join("bin");
        let datadir = self.db_datadir(pkg);
        let instance = self.db_instance(pkg);
        let port = self.db_port(pkg);
        let server = trouver_exe(&bin, &["postgres"])?;
        if !Moteur::Postgresql.donnees_initialisees(&datadir) {
            let exe = trouver_exe(&bin, &["initdb"])?;
            let args = vec![
                "-D".to_string(),
                datadir.display().to_string(),
                "-U".into(),
                "postgres".into(),
                "-A".into(),
                "trust".into(),
                "-E".into(),
                "UTF8".into(),
                "--no-locale".into(),
            ];
            self.init_donnees(pkg, &exe, &args, &datadir)?;
        }
        let mut s = ServiceSpec::new(&instance, &server, self.paths.logs().join(format!("{instance}.log")));
        s.args = vec![
            "-D".into(),
            datadir.display().to_string(),
            "-p".into(),
            port.to_string(),
            // Accessible uniquement depuis cette machine.
            "-c".into(),
            "listen_addresses=127.0.0.1".into(),
        ];
        s.cwd = pkg.path.clone();
        s.ports = vec![port];
        // Prêt seulement quand PostgreSQL accepte les connexions (pas pendant sa récupération).
        s.ready_check = Some((
            trouver_exe(&bin, &["pg_isready"])?,
            vec!["-h".into(), "127.0.0.1".into(), "-p".into(), port.to_string(), "-U".into(), "postgres".into()],
        ));
        let pg_ctl = trouver_exe(&bin, &["pg_ctl"])?;
        s.stop = StopStrategy::Command {
            program: pg_ctl,
            args: vec!["stop".into(), "-D".into(), datadir.display().to_string(), "-m".into(), "fast".into(), "-w".into()],
        };
        s.stop_timeout = Duration::from_secs(30);
        s.start_timeout = Duration::from_secs(60);
        Ok(s)
    }

    /// Initialise un dossier de données ; en cas d'échec, le dossier à moitié créé est supprimé.
    fn init_donnees(&self, pkg: &InstalledPackage, exe: &Path, args: &[String], datadir: &Path) -> Result<()> {
        tracing::info!(datadir = %datadir.display(), moteur = %pkg.package, "initialisation du dossier de données");
        if let Some(parent) = datadir.parent() {
            mkdir(parent)?;
        }
        if let Err(e) = check_config(&pkg.package, exe, args, &pkg.path) {
            // Un dossier à moitié créé bloquerait les essais suivants.
            let _ = std::fs::remove_dir_all(datadir);
            return Err(match e {
                Error::ConfigInvalide { detail, .. } => Error::BaseInit { detail },
                autre => autre,
            });
        }
        Ok(())
    }
}

/// Premier exécutable existant parmi `noms` dans `bin`.
fn trouver_exe(bin: &Path, noms: &[&str]) -> Result<PathBuf> {
    noms.iter()
        .map(|n| bin.join(platform::exe_name(n)))
        .find(|p| p.is_file())
        .ok_or_else(|| Error::ExecutableIntrouvable { chemin: bin.join(platform::exe_name(noms[0])) })
}

fn mkdir(p: &Path) -> Result<()> {
    std::fs::create_dir_all(p).map_err(|e| Error::fichier(p, e))
}

fn write(p: &Path, content: &str) -> Result<()> {
    if let Some(d) = p.parent() {
        mkdir(d)?;
    }
    std::fs::write(p, content).map_err(|e| Error::fichier(p, e))
}

/// Lance la vérification de configuration du serveur (`-t`) et renvoie sa sortie en cas d'échec.
fn check_config(service: &str, exe: &Path, args: &[String], cwd: &PathBuf) -> Result<()> {
    if !exe.is_file() {
        return Err(Error::ExecutableIntrouvable { chemin: exe.to_path_buf() });
    }
    let mut cmd = std::process::Command::new(exe);
    cmd.args(args).current_dir(cwd);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(platform::CREATE_NO_WINDOW);
    }
    let out = cmd.output().map_err(|e| Error::ServiceDemarrage { service: service.into(), detail: e.to_string(), journal: String::new() })?;
    if out.status.success() {
        return Ok(());
    }
    let detail = format!("{}{}", String::from_utf8_lossy(&out.stderr), String::from_utf8_lossy(&out.stdout)).trim().to_string();
    Err(Error::ConfigInvalide { service: service.into(), detail })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pkg(package: &str, version: &str, root: &Path) -> InstalledPackage {
        InstalledPackage {
            package: package.into(),
            version: version.into(),
            sha256: String::new(),
            installed_at: 0,
            path: root.join("bin").join(package).join(format!("{package}-{version}")),
        }
    }

    #[test]
    fn choisit_la_version() {
        let t = tempfile::tempdir().unwrap();
        let paths = Paths::new(t.path());
        let installed = vec![pkg("php", "8.3.9", t.path()), pkg("php", "8.3.15", t.path()), pkg("nginx", "1.30.7", t.path())];
        let mut settings = Settings::default();
        let st = Stack::new(&paths, &settings, &installed);
        assert_eq!(st.pick("php", None).unwrap().version, "8.3.15");
        assert_eq!(st.pick("php", Some("8.3.9")).unwrap().version, "8.3.9");
        assert_eq!(st.pick("php", Some("5.6.0")).unwrap().version, "8.3.15", "repli sur la plus récente");
        assert_eq!(st.pick("mariadb", None).unwrap_err().code(), "service.aucune_version");
        // Le choix « 8.3.9 » désigne la branche 8.3 → version la plus récente…
        settings.versions.php = Some("8.3.9".into());
        assert_eq!(Stack::new(&paths, &settings, &installed).default_php().unwrap().version, "8.3.15");
        // … sauf si une version est épinglée pour la branche.
        settings.php_pins.insert("8.3".into(), "8.3.9".into());
        assert_eq!(Stack::new(&paths, &settings, &installed).default_php().unwrap().version, "8.3.9");
    }

    #[test]
    fn mariadb_par_site_ports_et_instances() {
        let t = tempfile::tempdir().unwrap();
        let paths = Paths::new(t.path());
        paths.ensure_layout().unwrap();
        for s in ["prod", "neuf"] {
            std::fs::create_dir_all(paths.www().join(s)).unwrap();
        }
        let installed = vec![pkg("mariadb", "12.3.4", t.path()), pkg("mariadb", "11.4.14", t.path()), pkg("mariadb", "10.11.15", t.path())];
        let mut settings = Settings::default();
        settings.versions.mariadb = Some("12.3.4".into());
        settings.site_mariadb.insert("prod".into(), "11.4".into());
        settings.site_mariadb.insert("disparu".into(), "10.11".into());
        let st = Stack::new(&paths, &settings, &installed);

        assert_eq!(st.site_db("prod").unwrap().version, "11.4.14");
        assert_eq!(st.site_db("neuf").unwrap().version, "12.3.4");
        let needed: Vec<_> = st.mariadb_needed().iter().map(|p| p.version.clone()).collect();
        assert_eq!(needed, ["12.3.4", "11.4.14"], "10.11 n'est utilisée par aucun site existant");
        assert_eq!(st.db_port(&installed[0]), 3306);
        assert_eq!(st.db_port(&installed[1]), 31104);
        assert_eq!(st.db_port(&installed[2]), 31011);
        assert_eq!(st.db_instance(&installed[0]), "mariadb");
        assert_eq!(st.db_instance(&installed[1]), "mariadb-11.4");
    }

    #[test]
    fn mysql_et_postgresql_par_site() {
        let t = tempfile::tempdir().unwrap();
        let paths = Paths::new(t.path());
        paths.ensure_layout().unwrap();
        for s in ["wp", "laravel", "api", "ancien"] {
            std::fs::create_dir_all(paths.www().join(s)).unwrap();
        }
        let installed = vec![
            pkg("mariadb", "12.3.4", t.path()),
            pkg("mysql", "8.4.13", t.path()),
            pkg("mysql", "8.0.46", t.path()),
            pkg("postgresql", "17.12", t.path()),
            pkg("postgresql", "16.16", t.path()),
        ];
        let mut settings = Settings::default();
        settings.versions.mysql = Some("8.4".into());
        settings.versions.postgresql = Some("17".into());
        settings.site_db.insert("laravel".into(), "postgresql:17".into());
        settings.site_db.insert("api".into(), "postgresql:16".into());
        settings.site_db.insert("ancien".into(), "mysql:8.0".into());
        let st = Stack::new(&paths, &settings, &installed);

        assert_eq!(st.site_db("wp").unwrap().package, "mariadb", "sans choix : MariaDB par défaut");
        assert_eq!(st.site_db("laravel").unwrap().version, "17.12");
        assert_eq!(st.site_db("ancien").unwrap().version, "8.0.46");
        let v = |m| st.db_needed(m).iter().map(|p| p.version.clone()).collect::<Vec<_>>();
        assert_eq!(v(Moteur::Mysql), ["8.4.13", "8.0.46"]);
        assert_eq!(v(Moteur::Postgresql), ["17.12", "16.16"]);
        assert_eq!(v(Moteur::Mariadb), ["12.3.4"]);
        assert_eq!((st.db_port(&installed[1]), st.db_instance(&installed[1])), (3307, "mysql".into()));
        assert_eq!((st.db_port(&installed[2]), st.db_instance(&installed[2])), (40800, "mysql-8.0".into()));
        assert_eq!((st.db_port(&installed[3]), st.db_instance(&installed[3])), (5432, "postgresql".into()));
        assert_eq!((st.db_port(&installed[4]), st.db_instance(&installed[4])), (51600, "postgresql-16".into()));
        assert_eq!(st.db_datadir(&installed[4]), paths.data().join("postgresql-16"));
        assert!(st.db_client(&installed[3]).is_err(), "psql absent du faux paquet");
        // PostgreSQL : la version qui a déjà des données est préférée.
        let sans_choix = Settings::default();
        let st = Stack::new(&paths, &sans_choix, &installed);
        assert_eq!(st.default_db(Moteur::Postgresql).unwrap().version, "17.12");
        std::fs::create_dir_all(paths.data().join("postgresql-16")).unwrap();
        std::fs::write(paths.data().join("postgresql-16").join("PG_VERSION"), "16").unwrap();
        assert_eq!(st.default_db(Moteur::Postgresql).unwrap().version, "16.16");
    }

    #[test]
    fn mariadb_reste_sur_la_version_qui_a_les_donnees() {
        let t = tempfile::tempdir().unwrap();
        let paths = Paths::new(t.path());
        let installed = vec![pkg("mariadb", "12.3.4", t.path()), pkg("mariadb", "13.0.2", t.path())];
        let settings = Settings::default();
        let st = Stack::new(&paths, &settings, &installed);
        assert_eq!(st.pick(MARIADB, None).unwrap().version, "13.0.2", "aucune donnée : la plus récente");
        std::fs::create_dir_all(paths.data().join("mariadb-12.3").join("mysql")).unwrap();
        assert_eq!(st.pick(MARIADB, None).unwrap().version, "12.3.4", "pas de bascule vers une base vide");
        assert_eq!(st.pick(MARIADB, Some("13.0.2")).unwrap().version, "13.0.2", "choix explicite respecté");
        // Un site passe en 13.0 (données créées) : la version par défaut reste 12.3.
        std::fs::create_dir_all(paths.data().join("mariadb-13.0").join("mysql")).unwrap();
        let mut avec_site = Settings::default();
        avec_site.site_db.insert("demo".into(), "mariadb:13.0".into());
        let st = Stack::new(&paths, &avec_site, &installed);
        assert_eq!(st.default_mariadb().unwrap().version, "12.3.4", "pas de bascule vers l'instance d'un seul site");
        assert_eq!(st.site_db("autre").unwrap().version, "12.3.4");
        assert_eq!(st.site_db("demo").unwrap().version, "13.0.2");
        // Anciens réglages (site_mariadb) : même règle.
        let mut ancien = Settings::default();
        ancien.site_mariadb.insert("demo".into(), "13.0".into());
        assert_eq!(Stack::new(&paths, &ancien, &installed).default_mariadb().unwrap().version, "12.3.4");
    }

    #[test]
    fn php_par_site_et_versions_necessaires() {
        let t = tempfile::tempdir().unwrap();
        let paths = Paths::new(t.path());
        paths.ensure_layout().unwrap();
        for s in ["ancien", "moderne", "autre"] {
            std::fs::create_dir_all(paths.www().join(s)).unwrap();
        }
        let installed = vec![pkg("php", "7.4.33", t.path()), pkg("php", "8.3.37", t.path()), pkg("php", "8.2.36", t.path())];
        let mut settings = Settings::default();
        settings.versions.php = Some("8.3".into());
        settings.site_php.insert("ancien".into(), "7.4".into());
        settings.site_php.insert("autre".into(), "5.6".into()); // non installée → défaut
        settings.site_php.insert("supprime".into(), "8.2".into()); // site absent → ignoré
        let st = Stack::new(&paths, &settings, &installed);

        assert_eq!(st.site_php("ancien").unwrap().version, "7.4.33");
        assert_eq!(st.site_php("moderne").unwrap().version, "8.3.37");
        assert_eq!(st.site_php("autre").unwrap().version, "8.3.37");
        let needed: Vec<_> = st.php_needed().iter().map(|p| p.version.clone()).collect();
        assert_eq!(needed, ["8.3.37", "7.4.33"], "8.2 n'est utilisé par aucun site existant");
        assert_eq!(st.php_service_ids().len(), 8);

        // Le gabarit route chaque site (domaine et /dossier/) vers son PHP.
        let n = templates::render(&paths, templates::NGINX_CONF, st.web_context(&pkg("nginx", "1.30.7", t.path())).unwrap()).unwrap();
        assert!(n.contains("upstream php_7_4_33 {") && n.contains("server 127.0.0.1:9740;"));
        assert!(n.contains("location ^~ /ancien/ {"));
        let bloc_ancien = &n[n.find("location ^~ /ancien/").unwrap()..];
        assert!(bloc_ancien[..bloc_ancien.find("location ^~ /autre/").unwrap_or(bloc_ancien.len())].contains("fastcgi_pass php_7_4_33;"));
    }

    #[test]
    fn gabarits_nginx_et_apache_complets() {
        let t = tempfile::tempdir().unwrap();
        let paths = Paths::new(t.path());
        paths.ensure_layout().unwrap();
        std::fs::create_dir_all(paths.www().join("blog")).unwrap();
        let installed = vec![pkg("php", "8.3.37", t.path()), pkg("nginx", "1.30.7", t.path())];
        let settings = Settings::default();
        let st = Stack::new(&paths, &settings, &installed);
        let ctx = st.web_context(&installed[1]).unwrap();

        let n = templates::render(&paths, templates::NGINX_CONF, &ctx).unwrap();
        assert!(n.contains("upstream php_8_3_37 {"), "{n}");
        assert!(n.contains("server 127.0.0.1:9830;") && n.contains("server 127.0.0.1:9833;"));
        assert!(n.contains("server_name blog.test *.blog.test;"));
        assert!(n.contains("fastcgi_pass php_8_3_37;"));
        assert!(!n.contains(":\\"), "chemin Windows avec antislash dans nginx.conf");

        let a = templates::render(&paths, templates::HTTPD_CONF, &ctx).unwrap();
        // Le « / » final est indispensable avec SetHandler (sinon « No protocol handler »).
        assert!(a.contains("<Proxy \"balancer://php_8_3_37/\">"));
        assert!(a.contains("SetHandler \"proxy:balancer://php_8_3_37/\""));
        assert!(a.contains("BalancerMember \"fcgi://127.0.0.1:9831\""));
        assert!(a.contains("ServerName blog.test"));
    }

    #[test]
    fn ecoute_locale_par_defaut_et_reseau_sur_demande() {
        assert_eq!(adresses_ecoute(false, true), ["127.0.0.1:", "[::1]:"]);
        assert_eq!(adresses_ecoute(false, false), ["127.0.0.1:"], "sans IPv6, ::1 ferait échouer le démarrage");
        assert_eq!(adresses_ecoute(true, true), [""]);

        let t = tempfile::tempdir().unwrap();
        let paths = Paths::new(t.path());
        paths.ensure_layout().unwrap();
        std::fs::create_dir_all(paths.www().join("blog")).unwrap();
        let installed = vec![pkg("php", "8.3.37", t.path()), pkg("nginx", "1.30.7", t.path())];
        let mut settings = Settings::default();
        let rendu = |settings: &Settings| {
            let st = Stack::new(&paths, settings, &installed);
            let ctx = st.web_context(&installed[1]).unwrap();
            (
                templates::render(&paths, templates::NGINX_CONF, &ctx).unwrap(),
                templates::render(&paths, templates::HTTPD_CONF, &ctx).unwrap(),
            )
        };

        // Par défaut : boucle locale uniquement, aucune écoute sur toutes les interfaces.
        let (n, a) = rendu(&settings);
        assert!(n.contains("listen 127.0.0.1:80 default_server;"), "{n}");
        assert!(n.contains("listen 127.0.0.1:80;"), "vhost de site");
        assert!(!n.contains("listen 80"), "{n}");
        assert!(a.contains("Listen 127.0.0.1:80\n") || a.contains("Listen 127.0.0.1:80\r\n"), "{a}");
        assert!(!a.contains("Listen 80"), "{a}");

        // Accès réseau autorisé : toutes les interfaces.
        settings.acces_reseau = true;
        let (n, a) = rendu(&settings);
        assert!(n.contains("listen 80 default_server;") && n.contains("listen 80;"), "{n}");
        assert!(!n.contains("127.0.0.1:80"));
        assert!(a.contains("Listen 80"), "{a}");
    }

    #[test]
    fn configuration_personnalisee_par_site() {
        use crate::site_config::{chemin, LOCALHOST};
        let t = tempfile::tempdir().unwrap();
        let paths = Paths::new(t.path());
        paths.ensure_layout().unwrap();
        for s in ["blog", "boutique"] {
            std::fs::create_dir_all(paths.www().join(s)).unwrap();
        }
        let installed = vec![pkg("php", "8.3.37", t.path()), pkg("nginx", "1.30.7", t.path()), pkg("apache", "2.4.71", t.path())];
        let ecrire = |serveur, site: &str, texte: &str| {
            let f = chemin(&paths, serveur, site).unwrap();
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(&f, texte).unwrap();
            slash(&f)
        };
        // blog remplace « location / » (règles de cache) ; la page d'accueil ajoute une règle.
        let f_blog = ecrire(WebServer::Nginx, "blog", "expires off;\nlocation / {\n    try_files $celeris_file $uri /index.php?$args;\n}\n");
        let f_accueil = ecrire(WebServer::Nginx, LOCALHOST, "location /wordpress/ { try_files $uri /wordpress/index.php?$args; }\n");
        let f_apache = ecrire(WebServer::Apache, "boutique", "Header set X-Test 1\n");

        let settings = Settings::default();
        let st = Stack::new(&paths, &settings, &installed);
        let n = templates::render(&paths, templates::NGINX_CONF, st.web_context(&installed[1]).unwrap()).unwrap();
        let bloc = |n: &str, site: &str| -> String {
            let debut = n.find(&format!("# Site {site} ")).unwrap();
            let fin = n[debut + 1..].find("# Site ").map(|i| debut + 1 + i).unwrap_or(n.len());
            n[debut..fin].to_string()
        };
        let blog = bloc(&n, "blog");
        assert!(blog.contains(&format!("include \"{f_blog}\";")), "{blog}");
        assert!(!blog.contains("try_files $uri $uri/ /index.php?$query_string;"), "location / en double : {blog}");
        let boutique = bloc(&n, "boutique");
        assert!(!boutique.contains("etc/nginx/sites"), "pas de fichier nginx pour boutique");
        assert!(boutique.contains("location / {"), "location standard conservé");
        assert!(n[..n.find("# Site ").unwrap()].contains(&format!("include \"{f_accueil}\";")), "page d'accueil");

        let a = templates::render(&paths, templates::HTTPD_CONF, st.web_context(&installed[2]).unwrap()).unwrap();
        assert!(a.contains(&format!("Include \"{f_apache}\"")), "{a}");
        assert!(!a.contains(&f_blog), "les fichiers nginx ne vont pas dans Apache");
    }
}
