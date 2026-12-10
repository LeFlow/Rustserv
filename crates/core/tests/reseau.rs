//! Tests d'intégration qui utilisent Internet : ignorés par défaut.
//! Lancer avec : `cargo test -p rustserv-core --test reseau -- --ignored --nocapture`

use rustserv_core::catalog::{Catalog, Installer};
use rustserv_core::Paths;
use std::sync::atomic::AtomicBool;

/// Chaque version du catalogue intégré doit avoir au moins une URL qui répond.
#[tokio::test]
#[ignore]
async fn toutes_les_urls_du_catalogue_repondent() {
    let cat = Catalog::embedded().unwrap();
    let client = reqwest::Client::builder().user_agent("Rustserv-test").build().unwrap();
    let mut echecs = Vec::new();
    for (id, pkg) in &cat.packages {
        for r in &pkg.releases {
            let mut ok = false;
            for url in r.urls() {
                match client.head(url).send().await {
                    Ok(resp) if resp.status().is_success() => {
                        println!("OK   {id} {} → {url} ({:?} octets)", r.version, resp.content_length());
                        ok = true;
                        break;
                    }
                    Ok(resp) => println!("  {} {url}", resp.status()),
                    Err(e) => println!("  ERR {url} : {e}"),
                }
            }
            if !ok {
                echecs.push(format!("{id} {}", r.version));
            }
        }
    }
    assert!(echecs.is_empty(), "versions injoignables : {echecs:?}");
}

/// releases.json de windows.php.net est lisible et cohérent avec le catalogue.
#[tokio::test]
#[ignore]
async fn releases_php_officielles() {
    let client = reqwest::Client::builder().user_agent("Rustserv-test").build().unwrap();
    let r = rustserv_core::catalog::php_remote::fetch(&client).await.unwrap();
    for x in &r {
        println!("PHP {} ({}) {}", x.version, x.build.as_ref().unwrap().compiler, x.url);
    }
    assert!(r.iter().any(|x| x.branch.as_deref() == Some("8.3")));
    let mut cat = Catalog::embedded().unwrap();
    let ajout = cat.merge("php", r).unwrap();
    println!("versions absentes du catalogue intégré : {ajout:?}");
}

/// Recherche de mises à jour sur toutes les sources officielles.
#[tokio::test]
#[ignore]
async fn sources_de_mises_a_jour() {
    let client = reqwest::Client::builder().user_agent("Rustserv-test").build().unwrap();
    let t = rustserv_core::catalog::remote::fetch_all(&client).await;
    for (p, r) in &t.releases {
        println!("{p:<9} {:<10} {}  sha {}…", r.version, r.url, &r.sha256[..12]);
    }
    for (p, e) in &t.erreurs {
        println!("ERREUR {p} : {e}");
    }
    assert!(t.erreurs.is_empty(), "sources en échec : {:?}", t.erreurs);
    for p in ["php", "nginx", "apache", "mariadb", "composer", "adminer", "wp-cli"] {
        assert!(t.releases.iter().any(|(x, _)| x == p), "{p} : aucune version trouvée");
    }
    // Toutes les versions trouvées doivent être acceptées par le catalogue (https, SHA256…).
    let mut cat = Catalog::embedded().unwrap();
    for p in ["php", "nginx", "apache", "mariadb", "composer", "adminer", "wp-cli"] {
        let v: Vec<_> = t.releases.iter().filter(|(x, _)| x == p).map(|(_, r)| r.clone()).collect();
        let ajout = cat.merge(p, v).unwrap_or_else(|e| panic!("{p} : {e}"));
        println!("{p} : nouvelles par rapport au catalogue intégré : {ajout:?}");
    }
}

/// Installation réelle de Nginx dans un dossier temporaire.
#[tokio::test]
#[ignore]
async fn installe_nginx_reel() {
    let t = tempfile::tempdir().unwrap();
    let paths = Paths::new(t.path());
    paths.ensure_layout().unwrap();
    let cat = Catalog::embedded().unwrap();
    let r = cat.latest("nginx", None).unwrap();
    let inst = Installer::new(paths).unwrap();
    let p = inst.install("nginx", r, &AtomicBool::new(false), &|_| {}).await.unwrap();
    assert!(p.path.join("nginx.exe").is_file());
    assert!(p.path.join("conf").join("mime.types").is_file());
    println!("installé dans {}", p.path.display());
}

/// MySQL / PostgreSQL : en partant d'une version de retard, le sondage trouve la version
/// du catalogue et calcule la même empreinte (archive gardée dans le dossier fourni).
#[tokio::test]
#[ignore]
async fn sondage_mysql_et_postgresql() {
    use rustserv_core::catalog::remote;
    let cat = Catalog::embedded().unwrap();
    let client = reqwest::Client::builder().user_agent("Rustserv-test").build().unwrap();
    let dl = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/sondage");
    let mut modeles = Vec::new();
    let mut attendus = Vec::new();
    for (id, version, precedente) in [("postgresql", "16.16", "16.15"), ("mysql", "8.0.46", "8.0.45")] {
        let actuelle = cat.release(id, version).unwrap();
        // Modèle = version précédente, construite comme le ferait un ancien catalogue.
        let mut modele = remote::derivee(actuelle, precedente).unwrap();
        modele.sha256 = "0".repeat(64);
        modeles.push((id.to_string(), modele));
        attendus.push((id, actuelle.clone()));
    }
    let t = remote::sonder_bases(&client, modeles, &dl).await;
    assert!(t.erreurs.is_empty(), "{:?}", t.erreurs);
    for (id, attendu) in attendus {
        let (_, r) = t.releases.iter().find(|(p, _)| p == id).unwrap_or_else(|| panic!("{id} non trouvé"));
        println!("{id} {} → {} ({})", r.version, r.sha256, r.url);
        assert_eq!((r.version.as_str(), r.sha256.as_str(), r.url.as_str()), (attendu.version.as_str(), attendu.sha256.as_str(), attendu.url.as_str()));
        assert_eq!(r.mirrors, attendu.mirrors);
        assert!(dl.join(r.file_name()).exists(), "archive gardée pour l'installation");
    }
}
