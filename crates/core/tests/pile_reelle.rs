//! Test de bout en bout avec les vrais binaires (téléchargés une fois dans
//! `target/pile-test`). Ignoré par défaut :
//! `cargo test -p rustserv-core --test pile_reelle -- --ignored --nocapture`

use rustserv_core::catalog::{Catalog, Installer};
use rustserv_core::process::{ports, Supervisor};
use rustserv_core::services::Stack;
use rustserv_core::settings::WebServer;
use rustserv_core::{Paths, Settings};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

fn racine() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("..").join("target").join("pile-test")
}

async fn installe(inst: &Installer, cat: &Catalog, id: &str, branche: Option<&str>) {
    let r = cat.latest(id, branche).unwrap();
    if !inst.is_installed(id, &r.version) {
        println!("installation de {id} {}…", r.version);
        inst.install(id, r, &AtomicBool::new(false), &|_| {}).await.unwrap();
    }
}

async fn get(port: u16, host: &str, path: &str) -> (u16, String) {
    let c = reqwest::Client::builder().no_proxy().build().unwrap();
    let r = c.get(format!("http://127.0.0.1:{port}{path}")).header("Host", host).send().await.unwrap();
    (r.status().as_u16(), r.text().await.unwrap())
}

/// Même chemin que les boutons de l'écran Services.
#[tokio::test]
#[ignore]
async fn orchestrateur_tout_demarrer_tout_arreter() {
    use rustserv_core::orchestrator::{Group, Orchestrator};
    use rustserv_core::process::ServiceState;
    let paths = Paths::new(racine());
    paths.ensure_layout().unwrap();
    let cat = Catalog::embedded().unwrap();
    let inst = Installer::new(paths.clone()).unwrap();
    for (id, b) in [("nginx", None), ("php", Some("8.3")), ("mariadb", None)] {
        installe(&inst, &cat, id, b).await;
    }
    let libre = || std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let mut settings = Settings::default();
    settings.ports.http = libre();
    settings.ports.mariadb = libre();
    let installed = inst.installed().unwrap();
    let orch = Orchestrator::new(paths.clone(), Supervisor::new().unwrap());

    orch.start_all(&settings, &installed).await.unwrap_or_else(|e| panic!("{e}\n{}", e.params()));
    for g in orch.overview(&settings, &installed) {
        println!("{:?} {} {:?} → {:?}", g.group, g.software, g.version, g.state);
        assert!(matches!(g.state, ServiceState::EnCours { .. }), "{:?} pas en marche", g.group);
    }
    let (code, txt) = get(settings.ports.http, "localhost", "/index.php").await;
    assert_eq!(code, 200, "{txt}");

    // « Tout redémarrer » : nouveau port HTTP pris en compte, nouveaux processus.
    let pid = |s: &Settings, g: usize| match &orch.overview(s, &installed)[g].state {
        ServiceState::EnCours { pid, .. } => *pid,
        s => panic!("{s:?}"),
    };
    let avant = (pid(&settings, 0), pid(&settings, 2));
    let ancien_port = settings.ports.http;
    settings.ports.http = libre();
    let groupes = orch.restart_running(&settings, &installed).await.unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(groupes.len(), 3);
    assert_ne!(avant, (pid(&settings, 0), pid(&settings, 2)), "les processus auraient dû être relancés");
    assert_eq!(get(settings.ports.http, "localhost", "/index.php").await.0, 200, "nouveau port non appliqué");
    assert!(!rustserv_core::process::ports::is_listening(ancien_port), "ancien port toujours ouvert");

    // Arrêter PHP arrête aussi le serveur web qui en dépend.
    orch.stop(Group::Php).await.unwrap();
    let v = orch.overview(&settings, &installed);
    assert_eq!(v[0].state, ServiceState::Arrete, "le serveur web devrait être arrêté");
    assert!(matches!(v[2].state, ServiceState::EnCours { .. }), "MariaDB doit rester en marche");

    // Redémarrer le web relance PHP automatiquement.
    orch.start(Group::Web, &settings, &installed).await.unwrap();
    assert!(matches!(orch.overview(&settings, &installed)[1].state, ServiceState::EnCours { .. }));

    orch.supervisor().stop_all().await;
    for g in orch.overview(&settings, &installed) {
        assert_eq!(g.state, ServiceState::Arrete);
    }
}

/// Phase 2 : deux versions de PHP en parallèle, une par site, changement à chaud.
#[tokio::test]
#[ignore]
async fn multi_versions_php_par_site() {
    use rustserv_core::orchestrator::{Group, Orchestrator};
    let paths = Paths::new(racine());
    paths.ensure_layout().unwrap();
    let cat = Catalog::embedded().unwrap();
    let inst = Installer::new(paths.clone()).unwrap();
    for (id, b) in [("nginx", None), ("apache", None), ("php", Some("8.3")), ("php", Some("7.4"))] {
        installe(&inst, &cat, id, b).await;
    }
    for site in ["ancien", "moderne"] {
        let d = paths.www().join(site);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("v.php"), "<?php echo PHP_MAJOR_VERSION . '.' . PHP_MINOR_VERSION;").unwrap();
    }

    let mut settings = Settings::default();
    settings.ports.http = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    settings.versions.php = Some("8.3".into());
    settings.site_php.insert("ancien".into(), "7.4".into());
    let port = settings.ports.http;
    let installed = inst.installed().unwrap();

    // php -m valide pour chaque version installée.
    let st = Stack::new(&paths, &settings, &installed);
    for p in st.php_needed() {
        let ini = rustserv_core::php::ensure_php_ini(&paths, &p.path, &p.version, &settings).unwrap();
        let c = rustserv_core::php::check(&p.path, &p.version, &ini).unwrap_or_else(|e| panic!("{e}"));
        assert!(c.modules.contains(&"mbstring".to_string()), "PHP {} : {:?}", p.version, c.modules);
    }

    let orch = Orchestrator::new(paths.clone(), Supervisor::new().unwrap());
    for serveur in [WebServer::Nginx, WebServer::Apache] {
        settings.web_server = serveur;
        orch.start(Group::Web, &settings, &installed).await.unwrap_or_else(|e| panic!("{e}\n{}", e.params()));
        for (site, attendu) in [("ancien", "7.4"), ("moderne", "8.3")] {
            let (c1, par_domaine) = get(port, &format!("{site}.test"), "/v.php").await;
            let (c2, par_dossier) = get(port, "localhost", &format!("/{site}/v.php")).await;
            println!("{serveur:?} {site} : domaine → {c1} {par_domaine} | /{site}/ → {c2} {par_dossier}");
            assert_eq!(par_domaine, attendu, "{serveur:?} {site} par domaine");
            assert_eq!(par_dossier, attendu, "{serveur:?} {site} par dossier");
        }

        // Changement à chaud : « moderne » passe en 7.4, sans redémarrage manuel.
        settings.site_php.insert("moderne".into(), "7.4".into());
        orch.apply(&settings, &installed).await.unwrap();
        let (_, v) = get(port, "moderne.test", "/v.php").await;
        assert_eq!(v, "7.4", "{serveur:?} : changement à chaud non appliqué");
        settings.site_php.remove("moderne");
        orch.apply(&settings, &installed).await.unwrap();
        orch.stop(Group::Php).await.unwrap();
    }
    orch.supervisor().stop_all().await;
}

/// Phase 2 : mise à jour de branche réelle 8.3.36 → 8.3.37 (dossier dédié, recréé à chaque fois).
#[tokio::test]
#[ignore]
async fn mise_a_jour_de_branche_reelle() {
    use rustserv_core::catalog::Release;
    use rustserv_core::orchestrator::{Group, Orchestrator};
    use rustserv_core::php::ini::IniFile;
    use sha2::{Digest, Sha256};

    let root = racine().with_file_name("pile-maj");
    let _ = std::fs::remove_dir_all(&root);
    let paths = Paths::new(&root);
    paths.ensure_layout().unwrap();
    let cat = Catalog::embedded().unwrap();
    let inst = Installer::new(paths.clone()).unwrap();
    installe(&inst, &cat, "nginx", None).await;

    // Ancienne version 8.3.36 (archives) : SHA256 calculé au téléchargement, uniquement pour ce test.
    let mut ancienne: Release = cat.latest("php", Some("8.3")).unwrap().clone();
    let nouvelle = ancienne.clone();
    ancienne.version = "8.3.36".into();
    ancienne.url = "https://windows.php.net/downloads/releases/archives/php-8.3.36-nts-Win32-vs16-x64.zip".into();
    ancienne.mirrors = vec![];
    let octets = inst.client().get(&ancienne.url).send().await.unwrap().bytes().await.unwrap();
    ancienne.sha256 = hex::encode(Sha256::digest(&octets));
    inst.install("php", &ancienne, &AtomicBool::new(false), &|_| {}).await.unwrap();
    let old_dir = inst.install_dir("php", "8.3.36");

    // Personnalisations de l'utilisateur : réglage + DLL ajoutée à la main.
    let settings = Settings { ports: rustserv_core::settings::Ports { http: libre(), ..Default::default() }, ..Default::default() };
    let ini_old = rustserv_core::php::ensure_php_ini(&paths, &old_dir, "8.3.36", &settings).unwrap();
    let mut ini = IniFile::parse(&std::fs::read_to_string(&ini_old).unwrap());
    ini.set("memory_limit", "777M");
    std::fs::write(&ini_old, ini.to_text()).unwrap();
    std::fs::write(old_dir.join("ext").join("php_rustserv_test.dll"), "faux").unwrap();

    let site = paths.www().join("app");
    std::fs::create_dir_all(&site).unwrap();
    std::fs::write(site.join("i.php"), "<?php echo PHP_VERSION . ' ' . ini_get('memory_limit');").unwrap();

    let orch = Orchestrator::new(paths.clone(), Supervisor::new().unwrap());
    orch.start(Group::Web, &settings, &inst.installed().unwrap()).await.unwrap();
    let port = settings.ports.http;
    assert_eq!(get(port, "app.test", "/i.php").await.1, "8.3.36 777M");

    // 1. Échec de validation → retour arrière complet, l'ancienne version continue de servir.
    let mut casse = ini.clone();
    casse.enable_extension("rustserv_absente", false);
    std::fs::write(&ini_old, casse.to_text()).unwrap();
    let err = orch.upgrade_php_branch(&inst, &settings, "8.3", &nouvelle, false, &AtomicBool::new(false), &|_| {}).await.unwrap_err();
    println!("échec attendu : {err}");
    assert_eq!(err.code(), "php.invalide");
    assert!(!inst.is_installed("php", &nouvelle.version), "la nouvelle version aurait dû être retirée");
    assert!(!rustserv_core::php::php_ini_path(&paths, &nouvelle.version).exists());
    assert_eq!(get(port, "app.test", "/i.php").await.1, "8.3.36 777M");

    // 2. Mise à jour réussie, sans conserver l'ancienne version.
    std::fs::write(&ini_old, ini.to_text()).unwrap();
    let (rapport, nouveaux) = orch
        .upgrade_php_branch(&inst, &settings, "8.3", &nouvelle, false, &AtomicBool::new(false), &|_| {})
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    println!("{rapport:?}");
    assert!(rapport.ini_repris);
    assert_eq!(rapport.dll_copiees, ["ext/php_rustserv_test.dll"]);
    let (code, txt) = get(port, "app.test", "/i.php").await;
    println!("après mise à jour : {code} {txt}");
    assert_eq!(txt, format!("{} 777M", nouvelle.version), "bascule à chaud + réglage repris");
    assert!(!old_dir.exists(), "l'ancienne version aurait dû être supprimée");
    assert_eq!(nouveaux, settings);
    orch.supervisor().stop_all().await;
}

/// Phase 3 : extensions, dépendances, PECL, profils (dossier `target/pile-ext`).
#[tokio::test]
#[ignore]
async fn extensions_pecl_et_profils_reels() {
    use rustserv_core::orchestrator::{Group, Orchestrator};
    use rustserv_core::php::extensions::ExtState;
    use rustserv_core::process::ServiceState;

    let root = racine().with_file_name("pile-ext");
    let paths = Paths::new(&root);
    paths.ensure_layout().unwrap();
    let _ = std::fs::remove_dir_all(paths.etc().join("php")); // php.ini neufs à chaque exécution
    let cat = Catalog::embedded().unwrap();
    let inst = Installer::new(paths.clone()).unwrap();
    // Les DLL PECL d'un essai précédent restent dans bin/ : on repart d'une installation propre.
    for b in ["8.3", "7.4"] {
        let v = cat.latest("php", Some(b)).unwrap().version.clone();
        let _ = inst.uninstall("php", &v);
        installe(&inst, &cat, "php", Some(b)).await;
    }
    let settings = Settings::default();
    let orch = Orchestrator::new(paths.clone(), Supervisor::new().unwrap());
    let v83 = cat.latest("php", Some("8.3")).unwrap().version.clone();
    let v74 = cat.latest("php", Some("7.4")).unwrap().version.clone();
    let etat = |l: &[rustserv_core::php::extensions::ExtensionInfo], n: &str| l.iter().find(|e| e.name == n).map(|e| e.state);

    // 1. Analyse
    let l = orch.extensions(&inst, &settings, &v83).await.unwrap();
    let compte = |s| l.iter().filter(|e| e.state == s).count();
    println!(
        "PHP {v83} : {} actives, {} inactives, {} intégrées, {} en erreur",
        compte(ExtState::Active), compte(ExtState::Inactive), compte(ExtState::Integree), compte(ExtState::Erreur)
    );
    assert_eq!(etat(&l, "mbstring"), Some(ExtState::Active));
    assert_eq!(etat(&l, "core"), Some(ExtState::Integree));
    assert_eq!(compte(ExtState::Erreur), 0);

    // 2. Dépendances : mbstring est requise par exif.
    let e = orch.set_extension(&inst, &settings, &v83, "mbstring", false).await.unwrap_err();
    assert_eq!(e.code(), "extension.requise");
    orch.set_extension(&inst, &settings, &v83, "exif", false).await.unwrap();
    orch.set_extension(&inst, &settings, &v83, "mbstring", false).await.unwrap();
    let c = orch.set_extension(&inst, &settings, &v83, "exif", true).await.unwrap();
    assert!(c.modules.contains(&"mbstring".into()) && c.modules.contains(&"exif".into()), "mbstring réactivée automatiquement");

    // 3. Extension qui exige une bibliothèque absente → refus et php.ini restauré.
    let ini = rustserv_core::php::php_ini_path(&paths, &v83);
    let avant = std::fs::read_to_string(&ini).unwrap();
    let e = orch.set_extension(&inst, &settings, &v83, "pdo_firebird", true).await;
    println!("pdo_firebird → {:?}", e.as_ref().map(|_| "chargée").map_err(|e| e.code()));
    if let Err(e) = e {
        assert_eq!(e.code(), "php.invalide");
        assert_eq!(std::fs::read_to_string(&ini).unwrap(), avant, "php.ini non restauré");
    }

    // 4. PECL sur 8.3 (avec pool en marche : il doit être relancé).
    orch.start(Group::Php, &Settings { versions: rustserv_core::settings::Versions { php: Some("8.3".into()), ..Default::default() }, ..Default::default() }, &inst.installed().unwrap())
        .await
        .unwrap();
    let pid_avant = match orch.supervisor().state(&format!("php-{v83}#0")) { ServiceState::EnCours { pid, .. } => pid, s => panic!("{s:?}") };
    for ext in ["xdebug", "apcu", "redis"] {
        let r = orch.install_pecl(&inst, &settings, &v83, ext, &AtomicBool::new(false), &|_| {}).await.unwrap_or_else(|e| panic!("{ext} : {e}"));
        println!("PECL {ext} {} installée : {:?}", r.version, r.files);
    }
    let l = orch.extensions(&inst, &settings, &v83).await.unwrap();
    for ext in ["xdebug", "apcu", "redis"] {
        let info = l.iter().find(|e| e.name == ext).unwrap();
        assert_eq!(info.state, ExtState::Active, "{ext} : {:?}", info.erreur);
        assert!(info.pecl.is_some());
    }
    assert!(l.iter().find(|e| e.name == "xdebug").unwrap().zend);
    let pid_apres = match orch.supervisor().state(&format!("php-{v83}#0")) { ServiceState::EnCours { pid, .. } => pid, s => panic!("{s:?}") };
    assert_ne!(pid_avant, pid_apres, "le pool PHP aurait dû être relancé");

    // 5. Profil WordPress (imagick depuis PECL).
    let plan = orch.profile_plan(&inst, &settings, &v83, "wordpress").await.unwrap();
    println!("plan WordPress : {plan:?}");
    let r = orch.apply_profile(&inst, &settings, &v83, "wordpress", &AtomicBool::new(false), &|_| {}).await.unwrap_or_else(|e| panic!("{e}"));
    println!("échecs PECL : {:?}", r.echecs_pecl);
    assert!(r.echecs_pecl.is_empty());
    let apres = orch.profile_plan(&inst, &settings, &v83, "wordpress").await.unwrap();
    assert!(apres.is_empty(), "profil non entièrement appliqué : {apres:?}");

    // 6. PHP 7.4 (compilateur vc15).
    let l74 = orch.extensions(&inst, &settings, &v74).await.unwrap();
    let erreurs: Vec<_> = l74.iter().filter(|e| e.state == ExtState::Erreur).map(|e| (&e.name, &e.erreur)).collect();
    assert!(erreurs.is_empty(), "PHP 7.4 : extensions faussement en erreur {erreurs:?}");
    assert_eq!(etat(&l74, "gd2"), Some(ExtState::Active), "gd2 (7.4) doit être reconnue via le module gd");
    let r = orch.install_pecl(&inst, &settings, &v74, "apcu", &AtomicBool::new(false), &|_| {}).await.unwrap_or_else(|e| panic!("7.4 apcu : {e}"));
    println!("PHP {v74} : apcu {}", r.version);
    let r = orch.apply_profile(&inst, &settings, &v74, "laravel", &AtomicBool::new(false), &|_| {}).await.unwrap_or_else(|e| panic!("{e}"));
    println!("Laravel sur 7.4 : {:?} / échecs {:?}", r.plan, r.echecs_pecl);
    orch.supervisor().stop_all().await;
}

/// Phase 4 : HTTPS réel sur Nginx puis Apache, avec la CA locale (dossier `target/pile-https`).
/// La CA est approuvée **uniquement par le client de test** (pas d'installation dans Windows).
#[tokio::test]
#[ignore]
async fn https_nginx_et_apache() {
    use rustserv_core::orchestrator::{Group, Orchestrator};
    let root = racine().with_file_name("pile-https");
    let paths = Paths::new(&root);
    paths.ensure_layout().unwrap();
    let _ = rustserv_core::ssl::delete_all(&paths);
    let cat = Catalog::embedded().unwrap();
    let inst = Installer::new(paths.clone()).unwrap();
    for (id, b) in [("nginx", None), ("apache", None), ("php", Some("8.3"))] {
        installe(&inst, &cat, id, b).await;
    }
    let site = paths.www().join("demo");
    std::fs::create_dir_all(&site).unwrap();
    std::fs::write(site.join("index.php"), "<?php echo ($_SERVER['HTTPS'] ?? 'off') . ' ' . $_SERVER['HTTP_HOST'];").unwrap();

    let ca = rustserv_core::ssl::ensure_ca(&paths).unwrap();
    let ca_pem = std::fs::read(rustserv_core::ssl::ca_cert_path(&paths)).unwrap();
    let mut settings = Settings::default();
    settings.ports.http = libre();
    settings.ports.https = libre();
    let (http, https) = (settings.ports.http, settings.ports.https);
    let orch = Orchestrator::new(paths.clone(), Supervisor::new().unwrap());

    let client = reqwest::Client::builder()
        .no_proxy()
        .add_root_certificate(reqwest::Certificate::from_pem(&ca_pem).unwrap())
        .resolve("demo.test", std::net::SocketAddr::from(([127, 0, 0, 1], https)))
        .resolve("localhost", std::net::SocketAddr::from(([127, 0, 0, 1], https)))
        .build()
        .unwrap();

    for serveur in [WebServer::Nginx, WebServer::Apache] {
        settings.web_server = serveur;
        orch.start(Group::Web, &settings, &inst.installed().unwrap()).await.unwrap_or_else(|e| panic!("{serveur:?} : {e}\n{}", e.params()));
        for url in [format!("https://demo.test:{https}/"), format!("https://localhost:{https}/demo/index.php")] {
            let r = client.get(&url).send().await.unwrap_or_else(|e| panic!("{serveur:?} {url} : {e:?}"));
            let (code, version) = (r.status().as_u16(), r.version());
            let txt = r.text().await.unwrap();
            println!("{serveur:?} {url} → {code} {version:?} « {txt} »");
            assert_eq!(code, 200);
            assert!(txt.starts_with("on "), "PHP doit voir HTTPS=on : {txt}");
        }
        // Le HTTP reste disponible.
        assert_eq!(get(http, "demo.test", "/").await.1, format!("off demo.test"));
        orch.stop(Group::Php).await.unwrap();
    }
    println!("CA : {}", ca.info.nom);
    orch.supervisor().stop_all().await;
}

/// Création de sites en un clic (WordPress, Laravel, Symfony, vide) avec un vrai MariaDB,
/// servis par nginx ; retour en arrière complet si une étape échoue.
#[tokio::test]
#[ignore]
async fn creation_de_sites_reelle() {
    use rustserv_core::creation::{self, BaseCible, Demande, Modele};
    use rustserv_core::orchestrator::{Group, Orchestrator};
    let paths = Paths::new(racine());
    paths.ensure_layout().unwrap();
    let cat = Catalog::embedded().unwrap();
    let inst = Installer::new(paths.clone()).unwrap();
    for (id, b) in [("nginx", None), ("php", Some("8.3")), ("mariadb", None)] {
        installe(&inst, &cat, id, b).await;
    }
    let noms = ["cree-wp", "cree-laravel", "cree-symfony", "cree-vide", "cree-echec"];
    for n in noms {
        let _ = std::fs::remove_dir_all(paths.www().join(n));
    }
    let mut settings = Settings::default();
    settings.ports.http = libre();
    settings.ports.mariadb = libre();
    let http = settings.ports.http;
    let installed = inst.installed().unwrap();
    let orch = Orchestrator::new(paths.clone(), Supervisor::new().unwrap());
    orch.start(Group::Mariadb, &settings, &installed).await.unwrap_or_else(|e| panic!("{e}\n{}", e.params()));
    let (base, client) = {
        let st = Stack::new(&paths, &settings, &installed);
        let pkg = st.default_site_db().unwrap().clone();
        let client = st.db_client(&pkg).unwrap();
        (BaseCible { moteur: Stack::moteur_de(&pkg), version: pkg.version.clone(), port: settings.ports.mariadb, client: client.clone() }, client)
    };
    // Bases laissées par un essai précédent.
    for b in ["cree_wp", "cree_laravel", "cree_symfony"] {
        let _ = rustserv_core::migration::run::supprimer_base(&client, base.moteur, base.port, b).await;
    }

    let demande = |nom: &str, modele| Demande { nom: nom.into(), modele, titre: Some("Mon blog de test".into()), admin: None, mot_de_passe: None, email: None, langue: None };
    let etapes = std::sync::Mutex::new(Vec::new());
    let progression = |e| etapes.lock().unwrap().push(e);
    let mut resultats = Vec::new();
    for (nom, modele) in [("cree-vide", Modele::Vide), ("cree-wp", Modele::Wordpress), ("cree-laravel", Modele::Laravel), ("cree-symfony", Modele::Symfony)] {
        let debut = std::time::Instant::now();
        let url = format!("http://{nom}.test:{http}");
        let r = creation::creer(&paths, &settings, &inst, &cat, &demande(nom, modele), modele.avec_base().then_some(&base), &url, &progression)
            .await
            .unwrap_or_else(|e| panic!("{nom} : {e}\n{}", e.params()));
        println!("{nom} créé en {:.0} s : base {:?}, admin {:?} / {:?}", debut.elapsed().as_secs_f32(), r.base, r.admin, r.mot_de_passe);
        resultats.push(r);
    }
    println!("étapes : {:?}", etapes.lock().unwrap());
    assert!(std::fs::read_to_string(paths.www().join("cree-wp").join("wp-config.php")).unwrap().contains("'cree_wp'"));

    // Servis par nginx (nouveaux sites pris en compte au démarrage du serveur web).
    orch.start(Group::Web, &settings, &inst.installed().unwrap()).await.unwrap_or_else(|e| panic!("{e}\n{}", e.params()));
    // Comme le fichier hosts : les domaines .test résolus vers 127.0.0.1 (WordPress redirige
    // vers son adresse canonique http://cree-wp.test:<port>/).
    let mut client = reqwest::Client::builder().no_proxy();
    for n in noms {
        client = client.resolve(&format!("{n}.test"), std::net::SocketAddr::from(([127, 0, 0, 1], http)));
    }
    let client = client.build().unwrap();
    for (hote, attendu) in [("cree-vide.test", "cree-vide"), ("cree-wp.test", "Mon blog de test"), ("cree-laravel.test", "Laravel"), ("cree-symfony.test", "Symfony")] {
        let r = client.get(format!("http://{hote}:{http}/")).send().await.unwrap_or_else(|e| panic!("{hote} : {e:?}"));
        let (code, corps) = (r.status().as_u16(), r.text().await.unwrap());
        println!("{hote} → {code} ({} octets)", corps.len());
        assert!(code == 200 || (hote == "cree-symfony.test" && code == 404), "{hote} : {code}\n{}", &corps[..corps.len().min(600)]);
        assert!(corps.contains(attendu), "{hote} : « {attendu} » absent\n{}", &corps[..corps.len().min(600)]);
        if hote == "cree-wp.test" {
            assert!(corps.contains("lang=\"fr-FR\""), "WordPress doit être en français");
        }
    }

    // Échec (instance de base injoignable) : ni dossier ni base laissés.
    let mut injoignable = base.clone();
    injoignable.port = libre();
    let e = creation::creer(&paths, &settings, &inst, &cat, &demande("cree-echec", Modele::Laravel), Some(&injoignable), "http://cree-echec.test", &|_| {})
        .await
        .unwrap_err();
    println!("échec attendu : {} ({})", e.code(), e.params());
    assert_eq!(e.code(), "site.creation");
    assert!(!paths.www().join("cree-echec").exists(), "dossier retiré après échec");

    orch.supervisor().stop_all().await;
    for n in noms {
        let _ = std::fs::remove_dir_all(paths.www().join(n));
    }
}

/// Mailpit : installation depuis le catalogue, démarrage, `mail()` de PHP (php.ini réglé
/// automatiquement) → e-mail visible dans l'API de Mailpit, puis arrêt.
#[tokio::test]
#[ignore]
async fn mailpit_recoit_les_mails_de_php() {
    use rustserv_core::orchestrator::{Group, Orchestrator};
    let root = racine().with_file_name("pile-https");
    let paths = Paths::new(&root);
    paths.ensure_layout().unwrap();
    let cat = Catalog::embedded().unwrap();
    let inst = Installer::new(paths.clone()).unwrap();
    for (id, b) in [("php", Some("8.3")), ("mailpit", None)] {
        installe(&inst, &cat, id, b).await;
    }
    let mut settings = Settings::default();
    settings.ports.smtp = libre();
    settings.ports.mail_web = libre();
    let installed = inst.installed().unwrap();
    let orch = Orchestrator::new(paths.clone(), Supervisor::new().unwrap());
    orch.start(Group::Mail, &settings, &installed).await.unwrap_or_else(|e| panic!("{e}\n{}", e.params()));

    // php.ini existant : SMTP réglé vers Mailpit au démarrage de PHP (ensure_php_ini).
    let php = installed.iter().find(|p| p.package == "php" && p.version.starts_with("8.3")).unwrap();
    let ini = rustserv_core::php::ensure_php_ini(&paths, &php.path, &php.version, &settings).unwrap();
    let sujet = format!("Test Rustserv {}", std::process::id());
    let out = std::process::Command::new(php.path.join("php.exe"))
        .arg("-c")
        .arg(&ini)
        .arg("-r")
        .arg(format!("var_export(mail('client@exemple.test', '{sujet}', 'Bonjour', 'From: site@demo.test'));"))
        .output()
        .unwrap();
    let sortie = String::from_utf8_lossy(&out.stdout);
    println!("mail() → {sortie} {}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(sortie.trim(), "true");

    let api = format!("http://127.0.0.1:{}/api/v1/messages", settings.ports.mail_web);
    let j: serde_json::Value = reqwest::Client::builder().no_proxy().build().unwrap().get(&api).send().await.unwrap().json().await.unwrap();
    let sujets: Vec<&str> = j["messages"].as_array().unwrap().iter().filter_map(|m| m["Subject"].as_str()).collect();
    println!("Mailpit : {} message(s), dont « {sujet} »", sujets.len());
    assert!(sujets.contains(&sujet.as_str()), "{j}");

    orch.stop(Group::Mail).await.unwrap();
    assert!(!ports::is_listening(settings.ports.mail_web));
    orch.supervisor().stop_all().await;
}

/// Configuration personnalisée d'un site (etc/<serveur>/sites/<site>.conf) : incluse,
/// `location /` remplacé, contenu invalide refusé avec retour à l'ancien fichier.
#[tokio::test]
#[ignore]
async fn configuration_personnalisee_reelle() {
    use rustserv_core::orchestrator::{Group, Orchestrator};
    use rustserv_core::site_config;
    let root = racine().with_file_name("pile-https");
    let paths = Paths::new(&root);
    paths.ensure_layout().unwrap();
    let cat = Catalog::embedded().unwrap();
    let inst = Installer::new(paths.clone()).unwrap();
    for (id, b) in [("nginx", None), ("apache", None), ("php", Some("8.3"))] {
        installe(&inst, &cat, id, b).await;
    }
    let site = paths.www().join("demo");
    std::fs::create_dir_all(&site).unwrap();
    std::fs::write(site.join("index.php"), "<?php echo 'php';").unwrap();
    let mut settings = Settings::default();
    settings.ports.http = libre();
    settings.ports.https = libre();
    let http = settings.ports.http;
    let orch = Orchestrator::new(paths.clone(), Supervisor::new().unwrap());
    let client = reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).build().unwrap();

    let essais = [
        // nginx : propre « location / » (sinon « duplicate location ») + en-tête.
        (WebServer::Nginx, "add_header X-Perso nginx always;\nlocation / {\n    return 200 \"perso\";\n}\n", "directive_inconnue on;\n"),
        (WebServer::Apache, "Header always set X-Perso apache\nRedirectMatch 302 ^/ancien$ /nouveau\n", "DirectiveInconnue on\n"),
    ];
    for (serveur, valide, invalide) in essais {
        settings.web_server = serveur;
        let installed = inst.installed().unwrap();
        let stack = Stack::new(&paths, &settings, &installed);
        let f = site_config::enregistrer(&stack, "demo", valide).unwrap_or_else(|e| panic!("{serveur:?} : {e}\n{}", e.params()));
        orch.start(Group::Web, &settings, &installed).await.unwrap_or_else(|e| panic!("{serveur:?} : {e}\n{}", e.params()));

        let r = client.get(format!("http://127.0.0.1:{http}/ancien")).header("Host", "demo.test").send().await.unwrap();
        let entete = r.headers().get("x-perso").map(|v| v.to_str().unwrap().to_string());
        let (code, lieu) = (r.status().as_u16(), r.headers().get("location").map(|v| v.to_str().unwrap().to_string()));
        let corps = r.text().await.unwrap();
        println!("{serveur:?} /ancien → {code} X-Perso={entete:?} Location={lieu:?} « {corps} »");
        assert_eq!(entete.as_deref(), Some(if serveur == WebServer::Nginx { "nginx" } else { "apache" }));
        match serveur {
            WebServer::Nginx => assert_eq!((code, corps.as_str()), (200, "perso")),
            WebServer::Apache => assert!(code == 302 && lieu.unwrap().ends_with("/nouveau")),
        }

        // Contenu invalide : refusé par le serveur, ancien fichier remis, site toujours servi.
        let e = site_config::enregistrer(&stack, "demo", invalide).unwrap_err();
        println!("{serveur:?} invalide → {} : {}", e.code(), e.params());
        assert_eq!(e.code(), "config.invalide");
        assert_eq!(std::fs::read_to_string(&f).unwrap(), valide, "ancien fichier restauré");
        orch.apply(&settings, &installed).await.unwrap();
        let r = client.get(format!("http://127.0.0.1:{http}/ancien")).header("Host", "demo.test").send().await.unwrap();
        assert!(r.headers().contains_key("x-perso"), "configuration valide toujours appliquée");

        // Contenu vide : retour à la configuration standard.
        site_config::enregistrer(&stack, "demo", "").unwrap();
        assert!(!f.exists());
        orch.apply(&settings, &installed).await.unwrap();
        assert_eq!(get(http, "demo.test", "/").await, (200, "php".to_string()));
        orch.stop(Group::Php).await.unwrap();
    }
    orch.supervisor().stop_all().await;
}

/// Phase 4 : terminal intégré (vrai PowerShell via ConPTY) avec le PHP du site.
#[tokio::test]
#[ignore]
async fn terminal_avec_le_php_du_site() {
    use rustserv_core::terminal::Terminals;
    use std::sync::{Arc, Mutex};
    let paths = Paths::new(racine());
    paths.ensure_layout().unwrap();
    let cat = Catalog::embedded().unwrap();
    let inst = Installer::new(paths.clone()).unwrap();
    installe(&inst, &cat, "php", Some("7.4")).await;
    installe(&inst, &cat, "php", Some("8.3")).await;
    std::fs::create_dir_all(paths.www().join("ancien")).unwrap();
    let mut settings = Settings::default();
    settings.site_php.insert("ancien".into(), "7.4".into());
    let installed = inst.installed().unwrap();
    let st = Stack::new(&paths, &settings, &installed);
    let env = st.terminal_env(Some("ancien")).unwrap();
    let php = st.site_php("ancien").unwrap();
    rustserv_core::php::ensure_php_ini(&paths, &php.path, &php.version, &settings).unwrap();

    let sortie = Arc::new(Mutex::new(String::new()));
    let fini = Arc::new(Mutex::new(false));
    let (s2, f2) = (sortie.clone(), fini.clone());
    let terms = Terminals::default();
    let id = terms
        .open(&env, 120, 30, Arc::new(move |_, t| s2.lock().unwrap().push_str(&t)), Arc::new(move |_| *f2.lock().unwrap() = true))
        .unwrap();
    eprintln!("[test] terminal {id} ouvert");
    // ConPTY demande la position du curseur (ESC[6n) et attend la réponse avant de
    // lancer le shell. Dans l'app, xterm.js répond ; ici on simule le terminal.
    for _ in 0..50 {
        if sortie.lock().unwrap().contains("\x1b[6n") {
            terms.write(id, "\x1b[1;1R").unwrap();
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    terms.write(id, "php -r \"echo 'VERSION=' . PHP_VERSION . ' INI=' . php_ini_loaded_file();\"\r\n").unwrap();
    eprintln!("[test] commande 1 envoyée");
    terms.write(id, "Write-Output \"DOSSIER=$((Get-Location).Path)\"\r\n").unwrap();
    eprintln!("[test] commande 2 envoyée");

    let attendu = format!("VERSION={}", php.version);
    let mut ok = false;
    for _ in 0..100 {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        let s = sortie.lock().unwrap().clone();
        if s.contains(&attendu) && s.contains("DOSSIER=") && s.matches("DOSSIER=").count() >= 2 {
            ok = true;
            break;
        }
    }
    eprintln!("[test] attente terminée, ok = {ok}, {} caractères reçus", sortie.lock().unwrap().len());
    let s = sortie.lock().unwrap().clone();
    // Nettoyage des séquences d'échappement pour l'affichage.
    let lisible: String = s.lines().filter(|l| l.contains("VERSION=") || l.contains("DOSSIER=")).collect::<Vec<_>>().join("\n");
    println!("{lisible}");
    assert!(ok, "sortie inattendue :\n{s}");
    assert!(s.contains(&format!("{}", rustserv_core::php::php_ini_path(&paths, &php.version).display()).replace('\\', "\\")) || s.contains("php.ini"), "php.ini de Rustserv non utilisé");
    assert!(s.contains("www\\ancien"), "mauvais dossier de départ");

    eprintln!("[test] fermeture…");
    terms.close(id);
    eprintln!("[test] close() terminé");
    for _ in 0..50 {
        if *fini.lock().unwrap() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(*fini.lock().unwrap(), "le terminal ne s'est pas fermé");
}

/// Phase 5 : tests multi-versions et analyses de compatibilité sur un projet « historique ».
#[tokio::test]
#[ignore]
async fn retrocompatibilite_reelle() {
    use rustserv_core::compat::{analysis::Gravite, ops, runner::{Statut, TestKind}, tools};
    let paths = Paths::new(racine());
    paths.ensure_layout().unwrap();
    let cat = Catalog::embedded().unwrap();
    let inst = Installer::new(paths.clone()).unwrap();
    installe(&inst, &cat, "php", Some("7.4")).await;
    installe(&inst, &cat, "php", Some("8.3")).await;
    let settings = Settings::default();
    let v74 = cat.latest("php", Some("7.4")).unwrap().version.clone();
    let v83 = cat.latest("php", Some("8.3")).unwrap().version.clone();

    // Projet de test.
    let site = paths.www().join("historique");
    std::fs::create_dir_all(site.join("tests")).unwrap();
    std::fs::write(
        site.join("legacy.php"),
        "<?php\n$a = ['x' => 1];\nwhile (list($k, $v) = each($a)) {\n    echo \"$k=$v\\n\";\n}\necho utf8_encode('e'), \"\\n\";\n",
    )
    .unwrap();
    std::fs::write(site.join("script.php"), "<?php\necho str_contains('abc', 'b') ? 'oui' : 'non';\n").unwrap();
    std::fs::write(
        site.join("tests/ExempleTest.php"),
        "<?php\nuse PHPUnit\\Framework\\TestCase;\nfinal class ExempleTest extends TestCase {\n    public function testAddition(): void { $this->assertSame(4, 2 + 2); }\n    public function testStrContains(): void { $this->assertTrue(str_contains('abc', 'b')); }\n}\n",
    )
    .unwrap();

    // 1. Outils (installe aussi Composer).
    let t0 = std::time::Instant::now();
    let st = if tools::status(&paths).installes { tools::status(&paths) } else { ops::install_tools(&paths, &settings, &inst, &cat).await.unwrap_or_else(|e| panic!("{e}")) };
    println!("outils ({:.0?}) : phpcs {:?}, PHPCompatibility {:?}, PHPStan {:?}", t0.elapsed(), st.phpcs, st.phpcompatibility, st.phpstan);
    assert!(st.installes);

    // 2. Script : str_contains existe en 8.x, pas en 7.4.
    let r = ops::run_tests(&paths, &settings, &inst, "historique", TestKind::Script, Some("script.php".into()), &[v83.clone(), v74.clone()], &AtomicBool::new(false)).await.unwrap();
    for x in &r {
        println!("script PHP {} → {:?} ({} ms) : {}", x.version, x.statut, x.duree_ms, x.sortie.lines().find(|l| !l.trim().is_empty()).unwrap_or(""));
    }
    assert_eq!(r[0].version, v74, "résultats triés par version");
    assert_eq!(r[0].statut, Statut::Erreur);
    assert_eq!((r[1].statut, r[1].sortie.trim()), (Statut::Reussi, "oui"));

    // 3. PHPUnit 9.6 (compatible 7.4 → 8.x) installé dans le projet avec Composer.
    if !site.join("vendor/phpunit/phpunit/phpunit").is_file() {
        let php74 = inst.installed().unwrap().into_iter().find(|p| p.version == v74).unwrap();
        let ini = rustserv_core::php::ensure_php_ini(&paths, &php74.path, &php74.version, &settings).unwrap();
        let composer = inst.installed().unwrap().into_iter().find(|p| p.package == "composer").unwrap();
        let out = std::process::Command::new(php74.path.join("php.exe"))
            .arg("-c").arg(&ini).arg(composer.path.join("composer.phar"))
            .args(["require", "--dev", "phpunit/phpunit:^9.6", "--no-interaction", "--no-progress"])
            .current_dir(&site)
            .env("COMPOSER_HOME", paths.tmp().join("composer"))
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    }
    let r = ops::run_tests(&paths, &settings, &inst, "historique", TestKind::Phpunit, None, &[v74.clone(), v83.clone()], &AtomicBool::new(false)).await.unwrap();
    for x in &r {
        println!("PHPUnit PHP {} → {:?} {:?}", x.version, x.statut, x.resume);
    }
    assert_eq!(r[0].statut, Statut::Echec);
    assert_eq!(r[0].resume.as_ref().map(|s| (s.tests, s.erreurs)), Some((2, 1)));
    assert_eq!(r[1].statut, Statut::Reussi);
    assert_eq!(r[1].resume.as_ref().map(|s| s.tests), Some(2));

    // 4. PHPCompatibility : du code PHP 7.4 vers PHP 8.x (vendor ignoré).
    let rap = ops::phpcompatibility(&paths, &settings, &inst, "historique", "7.4", None, &AtomicBool::new(false)).await.unwrap_or_else(|e| panic!("{e}"));
    println!("PHPCompatibility {} : {} erreur(s), {} avertissement(s), {} ms", rap.cible, rap.erreurs, rap.avertissements, rap.duree_ms);
    for f in &rap.fichiers {
        for m in &f.messages {
            println!("  {}:{} [{:?}] {}", f.chemin, m.ligne, m.gravite, m.message);
        }
    }
    assert!(rap.fichiers.iter().all(|f| !f.chemin.starts_with("vendor/")), "vendor doit être ignoré");
    let legacy = rap.fichiers.iter().find(|f| f.chemin == "legacy.php").expect("legacy.php non signalé");
    assert!(legacy.messages.iter().any(|m| m.gravite == Gravite::Erreur && m.message.contains("each")));
    assert!(legacy.messages.iter().any(|m| m.message.contains("utf8_encode")));

    // 5. PHPStan niveau 5 pour PHP 8.3.
    let rap = ops::phpstan(&paths, &settings, &inst, "historique", 5, "8.3", &AtomicBool::new(false)).await.unwrap_or_else(|e| panic!("{e}"));
    println!("PHPStan {} : {} erreur(s), {} ms", rap.cible, rap.erreurs, rap.duree_ms);
    for f in &rap.fichiers {
        for m in &f.messages {
            println!("  {}:{} {}", f.chemin, m.ligne, m.message);
        }
    }
    assert!(rap.fichiers.iter().any(|f| f.chemin == "legacy.php" && f.messages.iter().any(|m| m.message.contains("each"))));
}

/// Installation de PHPUnit / Pest dans un projet neuf (sans composer.json), puis exécution.
#[tokio::test]
#[ignore]
async fn installation_phpunit_et_pest() {
    use rustserv_core::compat::{ops, runner::{Statut, TestKind}};
    let paths = Paths::new(racine());
    paths.ensure_layout().unwrap();
    let cat = Catalog::embedded().unwrap();
    let inst = Installer::new(paths.clone()).unwrap();
    installe(&inst, &cat, "php", Some("7.4")).await;
    installe(&inst, &cat, "php", Some("8.3")).await;
    let settings = Settings::default();
    let v74 = cat.latest("php", Some("7.4")).unwrap().version.clone();
    let v83 = cat.latest("php", Some("8.3")).unwrap().version.clone();

    // PHPUnit pour 7.4 + 8.3 → Composer doit choisir une version compatible 7.4 (9.x).
    let site = paths.www().join("neuf-phpunit");
    let _ = std::fs::remove_dir_all(&site);
    std::fs::create_dir_all(site.join("tests")).unwrap();
    std::fs::write(site.join("tests/SommeTest.php"), "<?php\nuse PHPUnit\\Framework\\TestCase;\nfinal class SommeTest extends TestCase {\n    public function testSomme(): void { $this->assertSame(4, 2 + 2); }\n}\n").unwrap();
    let versions = vec![v74.clone(), v83.clone()];
    let assert_absent = ops::run_tests(&paths, &settings, &inst, "neuf-phpunit", TestKind::Phpunit, None, &versions, &AtomicBool::new(false)).await.unwrap_err();
    assert_eq!(assert_absent.code(), "compat.phpunit_absent");
    let v = ops::install_test_framework(&paths, &settings, &inst, &cat, "neuf-phpunit", TestKind::Phpunit, &versions).await.unwrap_or_else(|e| panic!("{e}"));
    println!("PHPUnit installé : {v}");
    assert!(v.starts_with("9."), "PHPUnit compatible PHP 7.4 attendu, obtenu {v}");
    let r = ops::run_tests(&paths, &settings, &inst, "neuf-phpunit", TestKind::Phpunit, None, &versions, &AtomicBool::new(false)).await.unwrap();
    for x in &r {
        println!("  PHPUnit PHP {} → {:?} {:?}", x.version, x.statut, x.resume);
        assert_eq!(x.statut, Statut::Reussi, "{}", x.sortie);
    }

    // Pest pour PHP 8.3 seulement.
    let site = paths.www().join("neuf-pest");
    let _ = std::fs::remove_dir_all(&site);
    std::fs::create_dir_all(site.join("tests")).unwrap();
    std::fs::write(site.join("tests/SommeTest.php"), "<?php\ntest('somme', function () {\n    expect(2 + 2)->toBe(4);\n});\n").unwrap();
    let v = ops::install_test_framework(&paths, &settings, &inst, &cat, "neuf-pest", TestKind::Pest, &[v83.clone()]).await.unwrap_or_else(|e| panic!("{e}"));
    println!("Pest installé : {v}");
    let r = ops::run_tests(&paths, &settings, &inst, "neuf-pest", TestKind::Pest, None, &[v83.clone()], &AtomicBool::new(false)).await.unwrap();
    println!("  Pest PHP {} → {:?} {:?}", r[0].version, r[0].statut, r[0].resume);
    assert_eq!(r[0].statut, Statut::Reussi, "{}", r[0].sortie);
    assert_eq!(r[0].resume.as_ref().map(|s| s.tests), Some(1));
}

/// Adminer servi sous /adminer/ par nginx puis Apache, connecté automatiquement à MariaDB.
#[tokio::test]
#[ignore]
async fn adminer_connexion_automatique() {
    use rustserv_core::orchestrator::{Group, Orchestrator};
    let paths = Paths::new(racine());
    paths.ensure_layout().unwrap();
    let cat = Catalog::embedded().unwrap();
    let inst = Installer::new(paths.clone()).unwrap();
    for (id, b) in [("nginx", None), ("apache", None), ("php", Some("8.3")), ("mariadb", None), ("adminer", None)] {
        installe(&inst, &cat, id, b).await;
    }
    let mut settings = Settings::default();
    settings.ports.http = libre();
    settings.ports.mariadb = libre();
    let port = settings.ports.http;
    let installed = inst.installed().unwrap();
    let orch = Orchestrator::new(paths.clone(), Supervisor::new().unwrap());
    orch.start(Group::Mariadb, &settings, &installed).await.unwrap_or_else(|e| panic!("{e}"));

    for serveur in [WebServer::Nginx, WebServer::Apache] {
        settings.web_server = serveur;
        orch.start(Group::Web, &settings, &installed).await.unwrap_or_else(|e| panic!("{serveur:?} : {e}\n{}", e.params()));
        let client = reqwest::Client::builder().no_proxy().cookie_store(true).redirect(reqwest::redirect::Policy::none()).build().unwrap();
        let base = format!("http://127.0.0.1:{port}");

        // /adminer → /adminer/
        let r = client.get(format!("{base}/adminer")).send().await.unwrap();
        assert_eq!(r.status().as_u16(), 301, "{serveur:?} : redirection /adminer");

        // Première visite : connexion automatique puis redirection vers ?server=…&username=root.
        let r = client.get(format!("{base}/adminer/")).send().await.unwrap();
        let code = r.status().as_u16();
        let lieu = r.headers().get("location").map(|v| v.to_str().unwrap().to_string()).unwrap_or_default();
        println!("{serveur:?} /adminer/ → {code} {lieu}");
        assert!(code == 302 || code == 303, "{serveur:?} : connexion automatique attendue, reçu {code} : {}", r.text().await.unwrap_or_default().chars().take(500).collect::<String>());
        assert!(lieu.contains("username=root"), "{lieu}");

        // Adresse relative à /adminer/ (« ?server=… »).
        let url = if lieu.starts_with("http") { lieu.clone() } else if lieu.starts_with('/') { format!("{base}{lieu}") } else { format!("{base}/adminer/{lieu}") };
        let r = client.get(&url).send().await.unwrap();
        let code = r.status().as_u16();
        let page = r.text().await.unwrap();
        println!("{serveur:?} {url} → {code}, {} octets", page.len());
        assert_eq!(code, 200);
        assert!(page.contains("information_schema"), "{serveur:?} : liste des bases absente :\n{}", page.chars().take(800).collect::<String>());
        assert!(page.contains("Rustserv"), "nom personnalisé absent");
        orch.stop(Group::Php).await.unwrap();
    }
    orch.supervisor().stop_all().await;
}

/// Import RÉEL depuis le Laragon et le WAMP de la machine de développement (lecture seule
/// chez eux) vers `target/pile-test`. Ignoré si Laragon/WAMP sont absents.
#[tokio::test]
#[ignore]
async fn import_laragon_et_wamp_reel() {
    use rustserv_core::migration::detect::{detect, racines_standard, SourceKind};
    use rustserv_core::migration::run::{importer, ImportItem};
    use rustserv_core::orchestrator::{Group, Orchestrator};
    let paths = Paths::new(racine());
    paths.ensure_layout().unwrap();
    let cat = Catalog::embedded().unwrap();
    let inst = Installer::new(paths.clone()).unwrap();
    for (id, b) in [("nginx", None), ("php", Some("8.3")), ("mariadb", None)] {
        installe(&inst, &cat, id, b).await;
    }
    let mut settings = Settings::default();
    settings.ports.http = libre();
    settings.ports.mariadb = libre();

    // Nettoyage AVANT la détection (sinon les noms existants reçoivent un suffixe).
    for n in ["agence-web", "claude"] {
        let _ = std::fs::remove_dir_all(paths.www().join(n));
    }
    let d = detect(&paths, &settings, &racines_standard());
    for s in &d.sources {
        println!("source {:?} ({}) PHP {:?} : {:?}", s.kind, s.root.display(), s.php, s.serveurs.iter().map(|x| format!("{} [{} bases]", x.label, x.bases.len())).collect::<Vec<_>>());
    }
    let choisir = |k: SourceKind, n: &str| d.sites.iter().find(|s| s.source == k && s.nom == n).cloned();
    let (Some(lar), Some(wamp)) = (choisir(SourceKind::Laragon, "agence-web"), choisir(SourceKind::Wamp, "claude")) else {
        println!("Laragon/WAMP de test absents : test ignoré");
        return;
    };
    println!("à importer : {} → {} (base {:?}), {} → {} (base {:?})", lar.nom, lar.nom_propose, lar.base, wamp.nom, wamp.nom_propose, wamp.base);
    let items: Vec<ImportItem> = [&lar, &wamp]
        .iter()
        .map(|s| ImportItem { source: s.source, dossier: s.dossier.clone(), nom: s.nom_propose.clone(), type_site: s.type_site, base: s.base.clone(), php: Some("8.3".into()), convertir_url: true, mariadb: None })
        .collect();
    for i in &items {
        let _ = std::fs::remove_dir_all(paths.www().join(&i.nom));
    }

    let orch = Orchestrator::new(paths.clone(), Supervisor::new().unwrap());
    let installed = inst.installed().unwrap();
    orch.start(Group::Mariadb, &settings, &installed).await.unwrap_or_else(|e| panic!("{e}"));
    let t0 = std::time::Instant::now();
    let (res, nouveaux) = importer(&paths, &settings, &inst, &cat, &d.sources, &items, false, &|p| println!("  [{}] {:?} {}", p.site, p.etape, p.detail))
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    println!("import en {:.0?}", t0.elapsed());
    for r in &res {
        println!("{} : ok={} base={:?} {:?} → {:?} {:?}", r.nom, r.ok, r.base, r.ancienne_url, r.nouvelle_url, r.erreur);
        assert!(r.ok, "{} : {:?}", r.nom, r.erreur);
    }
    assert_eq!(nouveaux.site_php.get(&items[0].nom).map(String::as_str), Some("8.3"));
    // Les constantes WP_HOME/WP_SITEURL (prioritaires sur la base) doivent suivre.
    for i in &items {
        let wpc = std::fs::read_to_string(paths.www().join(&i.nom).join("wp-config.php")).unwrap();
        if let Some(h) = rustserv_core::migration::detect::wp_define(&wpc, "WP_HOME") {
            assert_eq!(h, format!("http://{}.test", i.nom), "{} : WP_HOME non converti", i.nom);
        }
    }

    // Le site WAMP converti doit répondre sur son nouveau domaine, sans renvoyer vers localhost.
    let installed = inst.installed().unwrap();
    orch.start(Group::Web, &nouveaux, &installed).await.unwrap_or_else(|e| panic!("{e}"));
    for i in &items {
        let host = format!("{}.test", i.nom);
        let c = reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).build().unwrap();
        let r = c.get(format!("http://127.0.0.1:{}/", nouveaux.ports.http)).header("Host", &host).send().await.unwrap();
        let code = r.status().as_u16();
        let lieu = r.headers().get("location").map(|v| v.to_str().unwrap().to_string()).unwrap_or_default();
        let corps = r.text().await.unwrap_or_default();
        println!("{host} → {code} {lieu} ({} octets)", corps.len());
        assert!(!lieu.contains("localhost"), "{host} renvoie encore vers l'ancienne adresse : {lieu}");
        assert!(code == 200 || (300..400).contains(&code), "{host} : {code}\n{}", corps.chars().take(600).collect::<String>());
        if code == 200 {
            assert!(!corps.contains("Error establishing a database connection"), "{host} : connexion à la base impossible");
        }
    }
    // Changement de domaine puis « Adapter les adresses » sur agence-web.
    let mut autre = nouveaux.clone();
    autre.tld = "localhost".into();
    let (avant, apres) = rustserv_core::migration::run::adapter_site(&paths, &autre, &inst, &cat, &items[0].nom, false).await.unwrap_or_else(|e| panic!("{e}"));
    println!("adapter : {avant:?} → {apres}");
    assert_eq!(apres, format!("http://{}.localhost", items[0].nom));
    assert!(avant.is_some());
    let wpc = std::fs::read_to_string(paths.www().join(&items[0].nom).join("wp-config.php")).unwrap();
    assert!(!wpc.contains(".test'"), "wp-config.php pointe encore vers .test");
    // La base doit être cohérente avec wp-config.php.
    let mariadb = inst.installed().unwrap().into_iter().find(|p| p.package == "mariadb").unwrap();
    let base = rustserv_core::migration::detect::wp_define(&wpc, "DB_NAME").unwrap();
    let out = std::process::Command::new(mariadb.path.join("bin").join("mariadb.exe"))
        .args(["--host=127.0.0.1", &format!("--port={}", autre.ports.mariadb), "--user=root", "-N", "-B", "-e"])
        .arg(format!("SELECT option_value FROM `{base}`.wp_options WHERE option_name IN ('siteurl','home')"))
        .output()
        .unwrap();
    let valeurs = String::from_utf8_lossy(&out.stdout);
    println!("base : {}", valeurs.replace('\n', " "));
    assert!(valeurs.lines().all(|l| l.trim() == apres), "siteurl/home en base : {valeurs}");
    orch.stop(Group::Php).await.unwrap();
    orch.start(Group::Web, &autre, &installed).await.unwrap();
    let c = reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).build().unwrap();
    let r = c.get(format!("http://127.0.0.1:{}/", autre.ports.http)).header("Host", format!("{}.localhost", items[0].nom)).send().await.unwrap();
    let lieu = r.headers().get("location").map(|v| v.to_str().unwrap().to_string()).unwrap_or_default();
    println!("après adaptation : {} {lieu}", r.status());
    assert!(!lieu.contains(".test"), "redirige encore vers l'ancien domaine : {lieu}");

    orch.supervisor().stop_all().await;
    // Aucun serveur temporaire ne doit survivre (processus « moniteur » de MySQL 8+).
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    let restants = std::process::Command::new("powershell")
        .args(["-NoProfile", "-Command", "(Get-CimInstance Win32_Process -Filter \"Name='mysqld.exe'\" | Where-Object { $_.CommandLine -like '*tmp*migration*donnees*' }).Count"])
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&restants.stdout).trim(), "0", "serveur MySQL temporaire orphelin");
}

/// MariaDB multi-versions : un site passe de la 12.3 (défaut) à la 11.4, sa base suit.
#[tokio::test]
#[ignore]
async fn mariadb_multi_versions_par_site() {
    use rustserv_core::catalog::remote;
    use rustserv_core::migration::run::deplacer_base;
    use rustserv_core::orchestrator::{Group, Orchestrator};
    use rustserv_core::process::ServiceState;
    let paths = Paths::new(racine().with_file_name("pile-mariadb"));
    paths.ensure_layout().unwrap();
    let mut cat = Catalog::embedded().unwrap();
    let inst = Installer::new(paths.clone()).unwrap();
    // MariaDB 11.4 : version prise sur mariadb.org (comme le fait la recherche de mises à jour).
    let t = remote::fetch_all(inst.client()).await;
    let r114: Vec<_> = t.releases.iter().filter(|(p, r)| p == "mariadb" && r.version.starts_with("11.4.")).map(|(_, r)| r.clone()).collect();
    cat.merge("mariadb", r114).unwrap();
    installe(&inst, &cat, "mariadb", Some("12.3")).await;
    installe(&inst, &cat, "mariadb", Some("11.4")).await;
    installe(&inst, &cat, "php", Some("8.3")).await;
    let installed = inst.installed().unwrap();

    let site = paths.www().join("prod-copie");
    std::fs::create_dir_all(&site).unwrap();
    std::fs::write(site.join("wp-config.php"), "<?php
define( 'DB_NAME', 'prodcopie' );
define( 'DB_HOST', '127.0.0.1' );
").unwrap();
    let mut settings = Settings::default();
    settings.ports.mariadb = libre();
    settings.versions.mariadb = Some(cat.latest("mariadb", Some("12.3")).unwrap().version.clone());
    let orch = Orchestrator::new(paths.clone(), Supervisor::new().unwrap());
    orch.start(Group::Mariadb, &settings, &installed).await.unwrap_or_else(|e| panic!("{e}"));

    // Données dans la MariaDB par défaut.
    let st = Stack::new(&paths, &settings, &installed);
    let src = st.site_db("prod-copie").unwrap().clone();
    let client = st.db_client(&src).unwrap();
    let sql = |client: &std::path::Path, port: u16, q: &str| {
        let o = std::process::Command::new(client).args(["--host=127.0.0.1", &format!("--port={port}"), "--user=root", "--default-character-set=utf8mb4", "-N", "-B", "-e", q]).output().unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8_lossy(&o.stdout).trim().to_string()
    };
    sql(&client, settings.ports.mariadb, "DROP DATABASE IF EXISTS prodcopie; CREATE DATABASE prodcopie; CREATE TABLE prodcopie.t (id INT PRIMARY KEY, nom VARCHAR(20)) COLLATE utf8mb4_uca1400_ai_ci; INSERT INTO prodcopie.t VALUES (1,'élément');");

    // Le site passe en 11.4.
    let mut nouveau = settings.clone();
    nouveau.site_mariadb.insert("prod-copie".into(), "11.4".into());
    let n = Stack::new(&paths, &nouveau, &installed);
    let dst = n.site_db("prod-copie").unwrap().clone();
    assert!(dst.version.starts_with("11.4."));
    let port_dst = orch.ensure_mariadb(&nouveau, &installed, &dst).await.unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(port_dst, 31104);
    let _ = sql(&n.db_client(&dst).unwrap(), port_dst, "DROP DATABASE IF EXISTS prodcopie");
    let base = deplacer_base(&paths, &site, &src, settings.ports.mariadb, &dst, port_dst).await.unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(base.as_deref(), Some("prodcopie"));
    let v = sql(&n.db_client(&dst).unwrap(), port_dst, "SELECT CONCAT(VERSION(), ' | ', nom) FROM prodcopie.t");
    println!("dans la 11.4 : {v}");
    assert!(v.starts_with("11.4.") && v.ends_with("élément"), "{v}");
    let wpc = std::fs::read_to_string(site.join("wp-config.php")).unwrap();
    assert!(wpc.contains("'127.0.0.1:31104'"), "{wpc}");
    assert!(sql(&client, settings.ports.mariadb, "SHOW DATABASES LIKE 'prodcopie'").contains("prodcopie"), "l'ancienne base doit être conservée");

    // Les deux instances tournent ; la vue Services les liste.
    orch.apply(&nouveau, &installed).await.unwrap();
    let vue = orch.overview(&nouveau, &installed);
    let db = vue.iter().find(|g| g.software == "mariadb").unwrap();
    println!("instances : {:?}", db.instances.iter().map(|i| format!("{} {} :{}", i.id, i.version, i.port)).collect::<Vec<_>>());
    assert_eq!(db.instances.len(), 2);
    assert!(db.members.iter().all(|m| matches!(m.state, ServiceState::EnCours { .. })), "{:?}", db.members);

    // PHP se connecte avec le DB_HOST du site.
    let php = installed.iter().find(|p| p.package == "php").unwrap();
    let ini = rustserv_core::php::ensure_php_ini(&paths, &php.path, &php.version, &nouveau).unwrap();
    let o = std::process::Command::new(php.path.join("php.exe")).arg("-c").arg(&ini).arg("-r")
        .arg("$m = new mysqli('127.0.0.1', 'root', '', 'prodcopie', 31104); echo $m->server_info;").output().unwrap();
    println!("PHP → {}", String::from_utf8_lossy(&o.stdout));
    assert!(String::from_utf8_lossy(&o.stdout).contains("11.4."));
    orch.supervisor().stop_all().await;
}

/// Annulation réelle : un script PHP de 30 s est interrompu, et le processus est tué.
#[tokio::test]
#[ignore]
async fn annulation_d_un_test_en_cours() {
    use rustserv_core::compat::{ops, runner::TestKind};
    use std::sync::Arc;
    let paths = Paths::new(racine());
    paths.ensure_layout().unwrap();
    let cat = Catalog::embedded().unwrap();
    let inst = Installer::new(paths.clone()).unwrap();
    installe(&inst, &cat, "php", Some("8.3")).await;
    let v83 = cat.latest("php", Some("8.3")).unwrap().version.clone();
    let site = paths.www().join("lent");
    std::fs::create_dir_all(&site).unwrap();
    std::fs::write(site.join("lent.php"), "<?php sleep(30); echo 'fini';").unwrap();

    let flag = Arc::new(AtomicBool::new(false));
    let f2 = flag.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        f2.store(true, std::sync::atomic::Ordering::Relaxed);
    });
    let debut = std::time::Instant::now();
    let r = ops::run_tests(&paths, &Settings::default(), &inst, "lent", TestKind::Script, Some("lent.php".into()), &[v83], &flag).await;
    println!("annulé après {:.1?} : {:?}", debut.elapsed(), r.as_ref().map(|_| "terminé").map_err(|e| e.code()));
    assert_eq!(r.unwrap_err().code(), "annule");
    assert!(debut.elapsed() < std::time::Duration::from_secs(5), "annulation trop lente");
    // Le processus PHP doit avoir été tué.
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    let o = std::process::Command::new("powershell")
        .args(["-NoProfile", "-Command", "(Get-CimInstance Win32_Process -Filter \"Name='php.exe'\" | Where-Object { $_.CommandLine -like '*lent.php*' }).Count"])
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&o.stdout).trim(), "0", "php.exe toujours en cours");
}

fn libre() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

/// Exécute du code PHP en ligne de commande avec le php.ini de Rustserv.
fn php_cli(paths: &Paths, php: &rustserv_core::catalog::InstalledPackage, code: &str) -> String {
    let ini = rustserv_core::php::ensure_php_ini(paths, &php.path, &php.version, &Settings::default()).unwrap();
    let out = std::process::Command::new(php.path.join("php.exe")).arg("-c").arg(&ini).arg("-r").arg(code).output().unwrap();
    format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr))
}

#[tokio::test]
#[ignore]
async fn mariadb_initialise_persiste_et_s_arrete_proprement() {
    let paths = Paths::new(racine());
    paths.ensure_layout().unwrap();
    let cat = Catalog::embedded().unwrap();
    let inst = Installer::new(paths.clone()).unwrap();
    installe(&inst, &cat, "mariadb", None).await;
    installe(&inst, &cat, "php", Some("8.3")).await;

    let mut settings = Settings::default();
    settings.ports.mariadb = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let port = settings.ports.mariadb;
    let installed = inst.installed().unwrap();
    let stack = Stack::new(&paths, &settings, &installed);
    let php = stack.default_php().unwrap();
    let sup = Supervisor::new().unwrap();

    // Premier démarrage (initialise data/mariadb-<branche> si besoin).
    let spec = stack.mariadb().unwrap_or_else(|e| panic!("{e}"));
    sup.start(spec).await.unwrap_or_else(|e| panic!("{e}\n{}", e.params()));
    let sql = format!(
        "$m = new mysqli('127.0.0.1', 'root', '', '', {port}); \
         $m->query('CREATE DATABASE IF NOT EXISTS rustserv_test'); \
         echo 'VERSION ' . $m->server_info;"
    );
    let out = php_cli(&paths, php, &sql);
    println!("{out}");
    assert!(out.contains("VERSION ") && out.contains("MariaDB"), "{out}");

    // Arrêt propre puis redémarrage : la base doit toujours exister.
    sup.stop("mariadb").await.unwrap();
    assert!(!ports::is_listening(port));
    let journal = std::fs::read_to_string(paths.logs().join("mariadb-error.log")).unwrap_or_default();
    assert!(journal.lines().rev().take(10).any(|l| l.contains("Shutdown complete")), "arrêt non propre :\n{journal}");

    let stack = Stack::new(&paths, &settings, &installed);
    sup.start(stack.mariadb().unwrap()).await.unwrap();
    let out = php_cli(&paths, php, &format!("$m = new mysqli('127.0.0.1', 'root', '', 'rustserv_test', {port}); echo 'BASE OK';"));
    println!("{out}");
    assert!(out.contains("BASE OK"), "{out}");
    sup.stop_all().await;
}

#[tokio::test]
#[ignore]
async fn nginx_puis_apache_servent_php() {
    let paths = Paths::new(racine());
    paths.ensure_layout().unwrap();
    let cat = Catalog::embedded().unwrap();
    let inst = Installer::new(paths.clone()).unwrap();
    installe(&inst, &cat, "nginx", None).await;
    installe(&inst, &cat, "apache", None).await;
    installe(&inst, &cat, "php", Some("8.3")).await;

    // Projets de test
    std::fs::write(paths.www().join("index.php"), "<?php echo 'ACCUEIL ' . PHP_VERSION;").unwrap();
    let demo = paths.www().join("demo").join("public");
    std::fs::create_dir_all(&demo).unwrap();
    std::fs::write(
        demo.join("index.php"),
        "<?php echo 'SITE ' . $_SERVER['HTTP_HOST'] . ' ' . ($_SERVER['REQUEST_URI'] ?? '') . ' ext=' . (extension_loaded('mbstring') ? 'mbstring' : 'non');",
    )
    .unwrap();
    // Fichiers cachés (jamais servis) et /.well-known/ (servi).
    std::fs::write(demo.join(".env"), "SECRET=1").unwrap();
    std::fs::create_dir_all(demo.join(".well-known")).unwrap();
    std::fs::write(demo.join(".well-known").join("ok.txt"), "OK").unwrap();
    // Réécriture façon WordPress/Laravel pour Apache.
    std::fs::write(
        demo.join(".htaccess"),
        "RewriteEngine On\nRewriteCond %{REQUEST_FILENAME} !-f\nRewriteCond %{REQUEST_FILENAME} !-d\nRewriteRule ^ index.php [L]\n",
    )
    .unwrap();

    let mut settings = Settings::default();
    settings.ports.http = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let port = settings.ports.http;
    let installed = inst.installed().unwrap();
    let sup = Supervisor::new().unwrap();

    // Pool PHP
    let stack = Stack::new(&paths, &settings, &installed);
    let php = stack.default_php().expect("PHP installé");
    for s in stack.php_specs(php).unwrap() {
        sup.start(s).await.unwrap();
    }

    for serveur in [WebServer::Nginx, WebServer::Apache] {
        settings.web_server = serveur;
        let stack = Stack::new(&paths, &settings, &installed);
        let spec = match stack.web_server() {
            Ok(s) => s,
            Err(e) => panic!("{serveur:?} : {e}"),
        };
        let id = spec.id.clone();
        if let Err(e) = sup.start(spec).await {
            panic!("{serveur:?} : {e}\n{}", e.params());
        }

        let (code, txt) = get(port, "localhost", "/index.php").await;
        println!("{serveur:?} localhost → {code} {txt}");
        assert_eq!(code, 200);
        assert!(txt.starts_with("ACCUEIL 8.3."), "{txt}");

        let (code, txt) = get(port, "demo.test", "/").await;
        println!("{serveur:?} demo.test → {code} {txt}");
        assert!(txt.starts_with("SITE demo.test /") && txt.ends_with("ext=mbstring"), "{txt}");

        // URL « jolie » réécrite vers index.php (try_files nginx / .htaccess Apache).
        let (code, txt) = get(port, "demo.test", "/articles/42").await;
        println!("{serveur:?} demo.test/articles/42 → {code} {txt}");
        assert_eq!(code, 200);
        assert!(txt.contains("/articles/42"), "{txt}");

        // DNS rebinding : un nom inconnu (site malveillant pointant vers 127.0.0.1) est refusé,
        // Adminer compris ; les adresses IP restent acceptées (accès depuis un téléphone).
        for chemin in ["/index.php", "/adminer/"] {
            let (code, txt) = get(port, "evil.example", chemin).await;
            println!("{serveur:?} evil.example{chemin} → {code}");
            assert!(code == 421 || code == 403, "{serveur:?} {chemin} : {code} {txt}");
            assert!(!txt.contains("ACCUEIL"));
        }
        assert_eq!(get(port, "127.0.0.1", "/index.php").await.0, 200);
        // Fichiers cachés : refusés par le site et via http://localhost/demo/.
        for (hote, chemin) in [("demo.test", "/.env"), ("localhost", "/demo/public/.env"), ("demo.test", "/.git/config")] {
            let (code, txt) = get(port, hote, chemin).await;
            println!("{serveur:?} {hote}{chemin} → {code}");
            assert!((code == 403 || code == 404) && !txt.contains("SECRET"), "{serveur:?} {hote}{chemin} : {code}");
        }
        let (code, txt) = get(port, "demo.test", "/.well-known/ok.txt").await;
        assert_eq!((code, txt.as_str()), (200, "OK"), "{serveur:?} .well-known");

        // Requêtes simultanées : le pool répartit la charge.
        let reqs = (0..16).map(|_| get(port, "demo.test", "/"));
        for (code, _) in futures_util::future::join_all(reqs).await {
            assert_eq!(code, 200);
        }

        sup.stop(&id).await.unwrap();
        assert!(!ports::is_listening(port), "{serveur:?} n'a pas libéré le port");
        let journal = rustserv_core::process::logs::tail(&paths.logs().join(format!("{id}.log")), 5);
        println!("{serveur:?} arrêté. Journal :\n{journal}");
    }
    sup.stop_all().await;
    assert!(!ports::is_listening(9830));
}

/// MySQL et PostgreSQL réels : installation (sans .pdb ni pgAdmin), initialisation, déplacement
/// d'une base MariaDB → MySQL, passage d'un site Laravel à PostgreSQL, connexion PHP, arrêt propre.
#[tokio::test]
#[ignore]
async fn mysql_et_postgresql_reels() {
    use rustserv_core::db::{ChoixBase, Moteur};
    use rustserv_core::migration::run::{changer_de_moteur, deplacer_base, Instance};
    use rustserv_core::orchestrator::{Group, Orchestrator};
    use rustserv_core::process::ServiceState;
    let paths = Paths::new(racine().with_file_name("pile-bases"));
    paths.ensure_layout().unwrap();
    let cat = Catalog::embedded().unwrap();
    // Archives déjà téléchargées (calcul des empreintes) : réutilisées si leur SHA256 correspond.
    let cache = racine().with_file_name("telechargements-db");
    let dl = paths.tmp().join("downloads");
    std::fs::create_dir_all(&dl).unwrap();
    for (id, b) in [("mysql", "8.4"), ("postgresql", "17")] {
        let nom = cat.latest(id, Some(b)).unwrap().file_name();
        if cache.join(&nom).is_file() && !dl.join(&nom).is_file() {
            std::fs::copy(cache.join(&nom), dl.join(&nom)).unwrap();
        }
    }
    let inst = Installer::new(paths.clone()).unwrap();
    installe(&inst, &cat, "mariadb", Some("12.3")).await;
    installe(&inst, &cat, "mysql", Some("8.4")).await;
    installe(&inst, &cat, "postgresql", Some("17")).await;
    installe(&inst, &cat, "php", Some("8.3")).await;
    let installed = inst.installed().unwrap();
    fn taille(p: &std::path::Path) -> u64 {
        std::fs::read_dir(p)
            .map(|rd| rd.flatten().map(|e| if e.path().is_dir() { taille(&e.path()) } else { e.metadata().map(|m| m.len()).unwrap_or(0) }).sum())
            .unwrap_or(0)
    }
    let pkg = |id: &str| installed.iter().find(|p| p.package == id).unwrap().clone();
    let (my, pg) = (pkg("mysql"), pkg("postgresql"));
    println!("installés : MySQL {} ({} Mo), PostgreSQL {} ({} Mo)", my.version, taille(&my.path) >> 20, pg.version, taille(&pg.path) >> 20);
    assert!(!pg.path.join("pgAdmin 4").exists() && !pg.path.join("doc").exists(), "pgAdmin exclu");
    assert!(!my.path.join("bin").join("mysqld.pdb").exists(), "symboles de débogage exclus");

    let mut settings = Settings::default();
    settings.ports.mariadb = libre();
    settings.ports.mysql = libre();
    settings.ports.postgresql = libre();
    let orch = Orchestrator::new(paths.clone(), Supervisor::new().unwrap());
    for g in [Group::Mariadb, Group::Mysql, Group::Postgresql] {
        let t0 = std::time::Instant::now();
        orch.start(g, &settings, &installed).await.unwrap_or_else(|e| panic!("{g:?} : {e}"));
        println!("{g:?} démarré en {:.1}s", t0.elapsed().as_secs_f32());
    }
    let st = Stack::new(&paths, &settings, &installed);
    let sql = |client: &std::path::Path, port: u16, q: &str| {
        let o = std::process::Command::new(client).args(["--host=127.0.0.1", &format!("--port={port}"), "--user=root", "--default-character-set=utf8mb4", "-N", "-B", "-e", q]).output().unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8_lossy(&o.stdout).trim().to_string()
    };
    let psql = |q: &str| {
        let o = std::process::Command::new(st.db_client(&pg).unwrap())
            .args(["-h", "127.0.0.1", "-p", &settings.ports.postgresql.to_string(), "-U", "postgres", "-d", "postgres", "-tAc", q])
            .output()
            .unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8_lossy(&o.stdout).trim().to_string()
    };
    println!("MySQL : {}", sql(&st.db_client(&my).unwrap(), settings.ports.mysql, "SELECT VERSION()"));
    println!("PostgreSQL : {}", psql("SELECT version()"));

    // Site Laravel : données dans MariaDB (collation propre à MariaDB 11+), puis passage à MySQL 8.4.
    let site = paths.www().join("appli");
    std::fs::create_dir_all(&site).unwrap();
    std::fs::write(site.join(".env"), "APP_NAME=Appli\nDB_CONNECTION=mysql\nDB_HOST=127.0.0.1\nDB_PORT=3306\nDB_DATABASE=appli\nDB_USERNAME=root\nDB_PASSWORD=\n").unwrap();
    let ma = pkg("mariadb");
    sql(&st.db_client(&ma).unwrap(), settings.ports.mariadb, "DROP DATABASE IF EXISTS appli; CREATE DATABASE appli; CREATE TABLE appli.t (id INT PRIMARY KEY, nom VARCHAR(20)) COLLATE utf8mb4_uca1400_ai_ci; INSERT INTO appli.t VALUES (1,'élément');");
    let _ = sql(&st.db_client(&my).unwrap(), settings.ports.mysql, "DROP DATABASE IF EXISTS appli");
    let base = deplacer_base(&paths, &site, &ma, settings.ports.mariadb, &my, settings.ports.mysql).await.unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(base.as_deref(), Some("appli"));
    let v = sql(&st.db_client(&my).unwrap(), settings.ports.mysql, "SELECT CONCAT(VERSION(), ' | ', nom) FROM appli.t");
    println!("MariaDB → MySQL : {v}");
    assert!(v.starts_with("8.4.") && v.ends_with("élément"), "{v}");

    // Passage à PostgreSQL : base convertie (données comprises), .env adapté.
    let _ = psql("DROP DATABASE IF EXISTS appli");
    let php8 = rustserv_core::conversion::php_pour_conversion(&installed).unwrap().clone();
    let src = Instance { pkg: &my, client: st.db_client(&my).unwrap(), port: settings.ports.mysql };
    let dst = Instance { pkg: &pg, client: st.db_client(&pg).unwrap(), port: settings.ports.postgresql };
    let (b, rapport) = changer_de_moteur(&paths, &site, "appli", &php8, &src, &dst).await.unwrap_or_else(|e| panic!("{e} {}", e.params()));
    assert_eq!(b.as_deref(), Some("appli"));
    assert_eq!(rapport.expect("rapport de conversion").lignes(), 1, "la ligne « élément » est convertie");
    assert_eq!(psql("SELECT datname FROM pg_database WHERE datname = 'appli'"), "appli");
    let env = std::fs::read_to_string(site.join(".env")).unwrap();
    assert!(env.contains("DB_CONNECTION=pgsql") && env.contains(&format!("DB_PORT={}", settings.ports.postgresql)) && env.contains("DB_USERNAME=postgres"), "{env}");
    // WordPress est refusé.
    let wp = paths.www().join("blog");
    std::fs::create_dir_all(&wp).unwrap();
    std::fs::write(wp.join("wp-config.php"), "<?php define( 'DB_NAME', 'blog' );").unwrap();
    let e = changer_de_moteur(&paths, &wp, "blog", &php8, &src, &dst).await.unwrap_err();
    assert_eq!(e.code(), "base.wordpress_postgresql");

    // PHP se connecte à MySQL (caching_sha2_password sans mot de passe) et à PostgreSQL.
    let php = pkg("php");
    let ini = rustserv_core::php::ensure_php_ini(&paths, &php.path, &php.version, &settings).unwrap();
    let code = format!(
        "$m = new mysqli('127.0.0.1', 'root', '', 'appli', {}); echo 'mysql ', $m->server_info, PHP_EOL; $p = new PDO('pgsql:host=127.0.0.1;port={};dbname=appli', 'postgres', ''); echo 'pgsql ', $p->query('select current_database()')->fetchColumn();",
        settings.ports.mysql, settings.ports.postgresql
    );
    let o = std::process::Command::new(php.path.join("php.exe"))
        .args(["-c", &ini.display().to_string(), "-d", "extension=mysqli", "-d", "extension=pdo_pgsql", "-r", &code])
        .env("PATH", format!("{};{}", php.path.display(), std::env::var("PATH").unwrap()))
        .output()
        .unwrap();
    let sortie = String::from_utf8_lossy(&o.stdout).to_string();
    println!("PHP → {sortie} {}", String::from_utf8_lossy(&o.stderr));
    assert!(sortie.contains("mysql 8.4.") && sortie.contains("pgsql appli"), "{sortie}");

    // Choix enregistré + vue Services.
    let mut s2 = settings.clone();
    s2.set_choix_base("appli", Some(&ChoixBase { moteur: Moteur::Postgresql, branche: "17".into() }));
    let vue = orch.overview(&s2, &installed);
    for m in ["mysql", "postgresql"] {
        let g = vue.iter().find(|g| g.software == m).unwrap_or_else(|| panic!("carte {m}"));
        assert!(matches!(g.state, ServiceState::EnCours { .. }), "{m} : {:?}", g.state);
    }

    // Arrêt propre (mysqladmin shutdown / pg_ctl stop), puis redémarrage : les données sont là.
    orch.stop(Group::Mysql).await.unwrap();
    orch.stop(Group::Postgresql).await.unwrap();
    assert!(!ports::is_listening(settings.ports.mysql) && !ports::is_listening(settings.ports.postgresql));
    let log_my = std::fs::read_to_string(paths.logs().join("mysql-error.log")).unwrap_or_default();
    let log_pg = std::fs::read_to_string(paths.logs().join("postgresql.log")).unwrap_or_default();
    assert!(log_my.contains("Shutdown complete"), "arrêt MySQL : {}", &log_my[log_my.len().saturating_sub(800)..]);
    assert!(log_pg.contains("database system is shut down"), "arrêt PostgreSQL : {}", &log_pg[log_pg.len().saturating_sub(800)..]);
    orch.start(Group::Mysql, &settings, &installed).await.unwrap();
    orch.start(Group::Postgresql, &settings, &installed).await.unwrap();
    assert!(sql(&st.db_client(&my).unwrap(), settings.ports.mysql, "SELECT nom FROM appli.t").ends_with("élément"));
    assert_eq!(psql("SELECT datname FROM pg_database WHERE datname = 'appli'"), "appli");
    orch.supervisor().stop_all().await;
}

/// Adminer connecté automatiquement à MySQL (root) et à PostgreSQL (postgres, extension pgsql
/// activée dans le PHP par défaut). Réutilise `target/pile-bases` (voir `mysql_et_postgresql_reels`).
#[tokio::test]
#[ignore]
async fn adminer_mysql_et_postgresql() {
    use rustserv_core::orchestrator::{Group, Orchestrator};
    use rustserv_core::php::extensions::ExtState;
    let paths = Paths::new(racine().with_file_name("pile-bases"));
    paths.ensure_layout().unwrap();
    let cat = Catalog::embedded().unwrap();
    let inst = Installer::new(paths.clone()).unwrap();
    for (id, b) in [("nginx", None), ("php", Some("8.3")), ("mysql", Some("8.4")), ("postgresql", Some("17")), ("adminer", None)] {
        installe(&inst, &cat, id, b).await;
    }
    let installed = inst.installed().unwrap();
    let mut settings = Settings::default();
    settings.ports.http = libre();
    settings.ports.mysql = libre();
    settings.ports.postgresql = libre();
    let orch = Orchestrator::new(paths.clone(), Supervisor::new().unwrap());
    let php = installed.iter().find(|p| p.package == "php").unwrap().version.clone();
    rustserv_core::php::ensure_php_ini(&paths, &installed.iter().find(|p| p.package == "php").unwrap().path, &php, &settings).unwrap();
    for ext in ["pgsql", "pdo_pgsql"] {
        let etat = orch.extensions(&inst, &settings, &php).await.unwrap();
        if etat.iter().any(|x| x.name == ext && matches!(x.state, ExtState::Inactive)) {
            orch.set_extension(&inst, &settings, &php, ext, true).await.unwrap_or_else(|e| panic!("{ext} : {e}"));
        }
    }
    for g in [Group::Mysql, Group::Postgresql, Group::Web] {
        orch.start(g, &settings, &installed).await.unwrap_or_else(|e| panic!("{g:?} : {e}"));
    }
    let base = format!("http://127.0.0.1:{}", settings.ports.http);
    for (requete, utilisateur, attendu) in [
        (format!("?port={}", settings.ports.mysql), "username=root", "information_schema"),
        (format!("?port={}&driver=pgsql", settings.ports.postgresql), "username=postgres", "postgres"),
    ] {
        let client = reqwest::Client::builder().no_proxy().cookie_store(true).redirect(reqwest::redirect::Policy::none()).build().unwrap();
        let r = client.get(format!("{base}/adminer/{requete}")).send().await.unwrap();
        let code = r.status().as_u16();
        let lieu = r.headers().get("location").map(|v| v.to_str().unwrap().to_string()).unwrap_or_default();
        println!("/adminer/{requete} → {code} {lieu}");
        assert!(code == 302 || code == 303, "connexion automatique attendue, reçu {code} : {}", r.text().await.unwrap_or_default().chars().take(600).collect::<String>());
        assert!(lieu.contains(utilisateur), "{lieu}");
        let url = if lieu.starts_with("http") { lieu.clone() } else if lieu.starts_with('/') { format!("{base}{lieu}") } else { format!("{base}/adminer/{lieu}") };
        let page = client.get(&url).send().await.unwrap().text().await.unwrap();
        assert!(page.contains(attendu) && !page.contains("Invalid credentials"), "{url} :\n{}", page.chars().take(1200).collect::<String>());
        println!("  connecté ({} octets)", page.len());
    }
    orch.supervisor().stop_all().await;
}

/// Conversion RÉELLE MySQL 8.4 → PostgreSQL 17 → MariaDB 12.3, données comprises
/// (schéma type WordPress + Laravel : dates zéro, booléens, enum, JSON, binaire, clé étrangère…).
#[tokio::test]
#[ignore]
async fn conversion_mysql_postgresql_mariadb() {
    use rustserv_core::conversion::{convertir, php_pour_conversion, Connexion};
    use rustserv_core::db::Moteur;
    use rustserv_core::orchestrator::{Group, Orchestrator};
    let paths = Paths::new(racine().with_file_name("pile-bases"));
    paths.ensure_layout().unwrap();
    let cat = Catalog::embedded().unwrap();
    let inst = Installer::new(paths.clone()).unwrap();
    for (id, b) in [("php", Some("8.3")), ("mariadb", Some("12.3")), ("mysql", Some("8.4")), ("postgresql", Some("17"))] {
        installe(&inst, &cat, id, b).await;
    }
    let installed = inst.installed().unwrap();
    let mut settings = Settings::default();
    settings.ports.mariadb = libre();
    settings.ports.mysql = libre();
    settings.ports.postgresql = libre();
    let orch = Orchestrator::new(paths.clone(), Supervisor::new().unwrap());
    for g in [Group::Mariadb, Group::Mysql, Group::Postgresql] {
        orch.start(g, &settings, &installed).await.unwrap_or_else(|e| panic!("{g:?} : {e}"));
    }
    let st = Stack::new(&paths, &settings, &installed);
    let pkg = |id: &str| installed.iter().find(|p| p.package == id).unwrap().clone();
    let (ma, my, pg) = (pkg("mariadb"), pkg("mysql"), pkg("postgresql"));
    let mysql = |client: &std::path::Path, port: u16, q: &str| {
        let o = std::process::Command::new(client)
            .args(["--host=127.0.0.1", &format!("--port={port}"), "--user=root", "--default-character-set=utf8mb4", "-N", "-B", "-e", q])
            .output()
            .unwrap();
        assert!(o.status.success(), "{q}\n{}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8_lossy(&o.stdout).trim().to_string()
    };
    let psql = |base: &str, q: &str| {
        let o = std::process::Command::new(st.db_client(&pg).unwrap())
            .args(["-h", "127.0.0.1", "-p", &settings.ports.postgresql.to_string(), "-U", "postgres", "-d", base, "-tA", "-F", "|", "-c", q])
            .env("PGCLIENTENCODING", "UTF8")
            .output()
            .unwrap();
        assert!(o.status.success(), "{q}\n{}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8_lossy(&o.stdout).replace("\r\n", "\n").trim().to_string()
    };
    let (cmy, cma) = (st.db_client(&my).unwrap(), st.db_client(&ma).unwrap());

    // Base source MySQL.
    mysql(&cmy, settings.ports.mysql, r#"SET SESSION sql_mode = '';
DROP DATABASE IF EXISTS conv; CREATE DATABASE conv CHARACTER SET utf8mb4; USE conv;
CREATE TABLE wp_posts (
  ID bigint unsigned NOT NULL AUTO_INCREMENT,
  post_author bigint unsigned NOT NULL DEFAULT '0',
  post_date datetime NOT NULL DEFAULT '0000-00-00 00:00:00',
  post_date_gmt datetime NOT NULL DEFAULT '0000-00-00 00:00:00',
  post_content longtext NOT NULL,
  post_title text NOT NULL,
  post_status varchar(20) NOT NULL DEFAULT 'publish',
  post_name varchar(200) NOT NULL DEFAULT '',
  menu_order int NOT NULL DEFAULT '0',
  PRIMARY KEY (ID), KEY post_name (post_name(191)), KEY type_status_date (post_status, post_date, ID)
) ENGINE=InnoDB;
INSERT INTO wp_posts (post_author, post_date, post_date_gmt, post_content, post_title, post_name) VALUES
 (1, '2024-03-01 10:00:00', '0000-00-00 00:00:00', 'Élément « accentué » 🚀\nligne 2', 'Bonjour l''été', 'bonjour'),
 (1, '2024-03-02 11:30:00', '2024-03-02 10:30:00', REPEAT('x', 70000), 'Long', 'long');
CREATE TABLE users (
  id bigint unsigned NOT NULL AUTO_INCREMENT PRIMARY KEY,
  name varchar(255) NOT NULL,
  email varchar(255) NOT NULL UNIQUE,
  is_admin tinyint(1) NOT NULL DEFAULT 0,
  role enum('admin','editor','user') NOT NULL DEFAULT 'user',
  settings json NULL,
  balance decimal(10,2) NOT NULL DEFAULT 0.00,
  avatar blob NULL,
  created_at timestamp NULL DEFAULT CURRENT_TIMESTAMP,
  birthday date NULL
);
INSERT INTO users (name, email, is_admin, role, settings, balance, avatar, birthday) VALUES
 ('Zoé', 'zoe@ex.test', 1, 'admin', '{"theme":"sombre","n":3}', 1234.56, UNHEX('00FF10'), '1990-05-17'),
 ('Ali', 'ali@ex.test', 0, 'editor', NULL, -5.50, NULL, NULL);
CREATE TABLE commandes (
  id int NOT NULL AUTO_INCREMENT PRIMARY KEY,
  user_id bigint unsigned NOT NULL,
  total decimal(10,2) NOT NULL,
  CONSTRAINT commandes_user_fk FOREIGN KEY (user_id) REFERENCES users (id) ON DELETE CASCADE
);
INSERT INTO commandes (user_id, total) VALUES (1, 10.00), (1, 20.50), (2, 3.00);
CREATE VIEW v_admins AS SELECT name FROM users WHERE is_admin = 1;
CREATE TRIGGER t_maj BEFORE UPDATE ON users FOR EACH ROW SET NEW.name = NEW.name;"#);

    let php = php_pour_conversion(&installed).unwrap().clone();
    // 1. MySQL → PostgreSQL
    let _ = psql("postgres", "DROP DATABASE IF EXISTS conv");
    psql("postgres", "CREATE DATABASE conv ENCODING 'UTF8'");
    let r = convertir(
        &paths,
        &php,
        &Connexion { moteur: Moteur::Mysql, port: settings.ports.mysql, base: "conv".into() },
        &Connexion { moteur: Moteur::Postgresql, port: settings.ports.postgresql, base: "conv".into() },
    )
    .await
    .unwrap_or_else(|e| panic!("{e}\n{}", e.params()));
    println!("MySQL → PostgreSQL : {} tables, {} lignes, {:.1}s", r.tables.len(), r.lignes(), r.secondes);
    for a in &r.avertissements {
        println!("  avertissement {} {}", a.code, a.params);
    }
    println!("  non convertis : {:?}", r.non_convertis);
    assert_eq!(r.lignes(), 7);
    assert_eq!(r.non_convertis.vues, ["v_admins"]);
    assert_eq!(r.non_convertis.declencheurs, ["t_maj"]);
    assert!(r.avertissements.iter().any(|a| a.code == "dates_zero"));

    assert_eq!(psql("conv", "SELECT post_title, post_content FROM wp_posts WHERE \"ID\" = 1"), "Bonjour l'été|Élément « accentué » 🚀\nligne 2");
    assert_eq!(psql("conv", "SELECT post_date_gmt IS NULL, length(post_content) FROM wp_posts ORDER BY \"ID\""), "t|30\nf|70000");
    assert_eq!(psql("conv", "SELECT is_admin, role, settings->>'theme', balance, encode(avatar, 'hex'), birthday FROM users ORDER BY id"), "t|admin|sombre|1234.56|00ff10|1990-05-17\nf|editor||-5.50||");
    assert_eq!(psql("conv", "SELECT data_type FROM information_schema.columns WHERE table_name = 'users' AND column_name = 'is_admin'"), "boolean");
    // Identifiants automatiques : la séquence repart après le plus grand.
    assert_eq!(psql("conv", "INSERT INTO users (name, email) VALUES ('Nouveau', 'n@ex.test') RETURNING id").lines().next(), Some("3"));
    // Clé étrangère avec suppression en cascade, enum contrôlé, unicité.
    psql("conv", "DELETE FROM users WHERE id = 1");
    assert_eq!(psql("conv", "SELECT count(*) FROM commandes"), "1");
    assert!(std::process::Command::new(st.db_client(&pg).unwrap())
        .args(["-h", "127.0.0.1", "-p", &settings.ports.postgresql.to_string(), "-U", "postgres", "-d", "conv", "-c", "UPDATE users SET role = 'pirate'"])
        .output().unwrap().stderr.len() > 0, "contrainte d'enum");
    assert_eq!(psql("conv", "SELECT count(*) FROM pg_indexes WHERE tablename = 'wp_posts'"), "3", "clé primaire + 2 index");

    // 2. PostgreSQL → MariaDB (chemin inverse).
    let _ = mysql(&cma, settings.ports.mariadb, "DROP DATABASE IF EXISTS conv2; CREATE DATABASE conv2 CHARACTER SET utf8mb4");
    let r2 = convertir(
        &paths,
        &php,
        &Connexion { moteur: Moteur::Postgresql, port: settings.ports.postgresql, base: "conv".into() },
        &Connexion { moteur: Moteur::Mariadb, port: settings.ports.mariadb, base: "conv2".into() },
    )
    .await
    .unwrap_or_else(|e| panic!("{e}\n{}", e.params()));
    println!("PostgreSQL → MariaDB : {} tables, {} lignes", r2.tables.len(), r2.lignes());
    for a in &r2.avertissements {
        println!("  avertissement {} {}", a.code, a.params);
    }
    assert_eq!(mysql(&cma, settings.ports.mariadb, "SELECT post_title FROM conv2.wp_posts WHERE ID = 1"), "Bonjour l'été");
    assert_eq!(mysql(&cma, settings.ports.mariadb, "SELECT is_admin, role, HEX(avatar), balance FROM conv2.users ORDER BY id"), "0\teditor\tNULL\t-5.50\n0\tuser\tNULL\t0.00");
    assert_eq!(mysql(&cma, settings.ports.mariadb, "INSERT INTO conv2.users (name, email) VALUES ('X', 'x@ex.test'); SELECT LAST_INSERT_ID()"), "4");
    let fk = mysql(&cma, settings.ports.mariadb, "SELECT DELETE_RULE FROM information_schema.REFERENTIAL_CONSTRAINTS WHERE CONSTRAINT_SCHEMA = 'conv2'");
    assert_eq!(fk, "CASCADE");

    // 3. Cible non vide : refus, rien n'est touché.
    let e = convertir(
        &paths,
        &php,
        &Connexion { moteur: Moteur::Mysql, port: settings.ports.mysql, base: "conv".into() },
        &Connexion { moteur: Moteur::Postgresql, port: settings.ports.postgresql, base: "conv".into() },
    )
    .await
    .unwrap_err();
    assert_eq!(e.code(), "base.cible_non_vide");
    orch.supervisor().stop_all().await;
}

/// Sauvegarde puis restauration de la base d'un site avec MariaDB, MySQL et PostgreSQL
/// (`target/pile-bases`, comme `mysql_et_postgresql_reels`) : données modifiées puis
/// remises, sauvegarde automatique avant restauration, MariaDB → MySQL accepté,
/// PostgreSQL → MariaDB refusé.
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn sauvegarde_et_restauration_reelles() {
    use rustserv_core::db::Moteur;
    use rustserv_core::orchestrator::{Group, Orchestrator};
    use rustserv_core::sauvegarde::{self, Genre, Instance};
    let paths = Paths::new(racine().with_file_name("pile-bases"));
    paths.ensure_layout().unwrap();
    let cat = Catalog::embedded().unwrap();
    let inst = Installer::new(paths.clone()).unwrap();
    installe(&inst, &cat, "mariadb", Some("12.3")).await;
    installe(&inst, &cat, "mysql", Some("8.4")).await;
    installe(&inst, &cat, "postgresql", Some("17")).await;
    let installed = inst.installed().unwrap();
    let mut settings = Settings::default();
    settings.ports.mariadb = libre();
    settings.ports.mysql = libre();
    settings.ports.postgresql = libre();
    let orch = Orchestrator::new(paths.clone(), Supervisor::new().unwrap());
    for g in [Group::Mariadb, Group::Mysql, Group::Postgresql] {
        orch.start(g, &settings, &installed).await.unwrap_or_else(|e| panic!("{g:?} : {e}"));
    }
    let st = Stack::new(&paths, &settings, &installed);
    let instance = |id: &str, port: u16| {
        let pkg = installed.iter().find(|p| p.package == id).unwrap();
        let moteur = Stack::moteur_de(pkg);
        Instance { moteur, branche: moteur.branche(&pkg.version), port, bin: pkg.path.join("bin"), client: st.db_client(pkg).unwrap() }
    };
    let instances = [instance("mariadb", settings.ports.mariadb), instance("mysql", settings.ports.mysql), instance("postgresql", settings.ports.postgresql)];
    // Requête dans une base (« » = base système).
    let sql = |i: &Instance, base: &str, q: &str| -> String {
        let o = if i.moteur == Moteur::Postgresql {
            let b = if base.is_empty() { "postgres" } else { base };
            // psql -c reçoit la requête dans l'encodage ANSI de Windows : envoyée en UTF-8 sur stdin.
            use std::io::Write;
            let mut c = std::process::Command::new(&i.client)
                .args(["-h", "127.0.0.1", "-p", &i.port.to_string(), "-U", "postgres", "-d", b, "-tA", "-v", "ON_ERROR_STOP=1"])
                .env("PGCLIENTENCODING", "UTF8")
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            c.stdin.take().unwrap().write_all(format!("{q};\n").as_bytes()).unwrap();
            c.wait_with_output()
        } else {
            let mut a = vec!["--host=127.0.0.1".to_string(), format!("--port={}", i.port), "--user=root".into(), "--default-character-set=utf8mb4".into(), "-N".into(), "-B".into()];
            if !base.is_empty() {
                a.push(base.into());
            }
            a.extend(["-e".to_string(), q.into()]);
            std::process::Command::new(&i.client).args(a).output()
        }
        .unwrap();
        assert!(o.status.success(), "{q} : {}", String::from_utf8_lossy(&o.stderr));
        // Le client MySQL Windows termine ses lignes par \r\r\n.
        String::from_utf8_lossy(&o.stdout).lines().map(|l| l.trim_end_matches('\r')).collect::<Vec<_>>().join("\n").trim().to_string()
    };

    for i in &instances {
        let site = format!("sauve-{:?}", i.moteur).to_lowercase();
        let base = site.replace('-', "_");
        let dossier = paths.www().join(&site);
        let _ = std::fs::remove_dir_all(&dossier);
        let _ = std::fs::remove_dir_all(sauvegarde::dossier(&paths, &site));
        std::fs::create_dir_all(&dossier).unwrap();
        std::fs::write(dossier.join(".env"), format!("DB_CONNECTION=mysql\nDB_DATABASE={base}\n")).unwrap();
        assert_eq!(rustserv_core::migration::run::base_du_site(&dossier).as_deref(), Some(base.as_str()));
        rustserv_core::migration::run::supprimer_base(&i.client, i.moteur, i.port, &base).await.unwrap();
        rustserv_core::migration::run::creer_base(&i.client, i.moteur, i.port, &base).await.unwrap();
        sql(i, &base, "CREATE TABLE articles (id INT PRIMARY KEY, titre VARCHAR(100))");
        sql(i, &base, "INSERT INTO articles VALUES (1, 'Été à Noël'), (2, 'Deuxième')");

        let s = sauvegarde::sauvegarder(&paths, &site, &base, i, Genre::Manuelle).await.unwrap_or_else(|e| panic!("{:?} : {e}\n{}", i.moteur, e.params()));
        println!("{:?} {} : {} ({} octets)", i.moteur, i.branche, s.fichier, s.taille);
        assert!(s.taille > 100 && s.chemin.is_file());

        // Données modifiées puis restaurées.
        sql(i, &base, "DELETE FROM articles WHERE id = 1");
        sql(i, &base, "INSERT INTO articles VALUES (3, 'Après la sauvegarde')");
        let avant = sauvegarde::restaurer(&paths, &site, &s.fichier, &base, i).await.unwrap_or_else(|e| panic!("{:?} : {e}\n{}", i.moteur, e.params()));
        let avant = avant.expect("sauvegarde automatique de l'état précédent");
        assert_eq!(avant.genre, Genre::Auto);
        assert_eq!(sql(i, &base, "SELECT titre FROM articles ORDER BY id"), "Été à Noël\nDeuxième", "{:?}", i.moteur);
        // L'état d'avant la restauration est lui-même restaurable.
        sauvegarde::restaurer(&paths, &site, &avant.fichier, &base, i).await.unwrap();
        assert_eq!(sql(i, &base, "SELECT titre FROM articles ORDER BY id"), "Deuxième\nAprès la sauvegarde");
        assert_eq!(sauvegarde::lister(&paths, &site).len(), 3, "manuelle + 2 automatiques");
    }

    // MariaDB → MySQL : accepté (ligne « sandbox » de MariaDB retirée, collations converties).
    // Sauvegarde MariaDB copiée dans le dossier du site MySQL.
    let (mariadb, mysql) = (&instances[0], &instances[1]);
    let manuelle = |site: &str| sauvegarde::lister(&paths, site).into_iter().find(|s| s.genre == Genre::Manuelle).unwrap();
    let s = manuelle("sauve-mariadb");
    std::fs::copy(&s.chemin, sauvegarde::dossier(&paths, "sauve-mysql").join(&s.fichier)).unwrap();
    sauvegarde::restaurer(&paths, "sauve-mysql", &s.fichier, "sauve_mysql", mysql).await.unwrap_or_else(|e| panic!("MariaDB → MySQL : {e}
{}", e.params()));
    assert_eq!(sql(mysql, "sauve_mysql", "SELECT titre FROM articles ORDER BY id"), "Été à Noël
Deuxième");

    // PostgreSQL → MariaDB : refusé, rien n'est touché.
    let s = manuelle("sauve-postgresql");
    std::fs::copy(&s.chemin, sauvegarde::dossier(&paths, "sauve-mariadb").join(&s.fichier)).unwrap();
    let e = sauvegarde::restaurer(&paths, "sauve-mariadb", &s.fichier, "sauve_mariadb", mariadb).await.unwrap_err();
    assert_eq!(e.code(), "sauvegarde.moteur");
    assert_eq!(sql(mariadb, "sauve_mariadb", "SELECT COUNT(*) FROM articles"), "2");
    for g in [Group::Mariadb, Group::Mysql, Group::Postgresql] {
        orch.stop(g).await.unwrap();
    }
}

/// Lit un paquet DBGp envoyé par Xdebug : `<longueur>\0<xml>\0`.
async fn dbgp_lire(s: &mut tokio::net::TcpStream) -> String {
    use tokio::io::AsyncReadExt;
    let mut longueur = Vec::new();
    loop {
        let o = s.read_u8().await.expect("connexion Xdebug fermée");
        if o == 0 {
            break;
        }
        longueur.push(o);
    }
    let n: usize = String::from_utf8(longueur).unwrap().parse().unwrap();
    let mut xml = vec![0; n + 1];
    s.read_exact(&mut xml).await.unwrap();
    String::from_utf8_lossy(&xml[..n]).into_owned()
}

async fn dbgp_commande(s: &mut tokio::net::TcpStream, c: &str) -> String {
    use tokio::io::AsyncWriteExt;
    s.write_all(format!("{c}\0").as_bytes()).await.unwrap();
    dbgp_lire(s).await
}

/// Xdebug prêt à l'emploi (`target/pile-test`, PHP 8.3) : installation PECL + activation
/// comme le bouton de l'interface, réglages posés, vraie session de débogage comme VS Code
/// (script lancé par la configuration « lancer le script ouvert » : point d'arrêt, variable),
/// puis page servie par nginx → Xdebug se connecte à l'éditeur. Xdebug est désactivé à la fin.
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn xdebug_session_reelle() {
    use rustserv_core::orchestrator::{Group, Orchestrator};
    use rustserv_core::php::extensions::ExtState;
    use rustserv_core::php::{transaction, xdebug};
    use std::time::Duration;
    let paths = Paths::new(racine());
    paths.ensure_layout().unwrap();
    let cat = Catalog::embedded().unwrap();
    let inst = Installer::new(paths.clone()).unwrap();
    installe(&inst, &cat, "php", Some("8.3")).await;
    installe(&inst, &cat, "nginx", None).await;
    let mut settings = Settings::default();
    settings.ports.http = libre();
    let installed = inst.installed().unwrap();
    let php = Stack::new(&paths, &settings, &installed).default_php().unwrap().clone();
    let v = php.version.clone();
    let orch = Orchestrator::new(paths.clone(), Supervisor::new().unwrap());

    // 1. Activation comme dans l'interface : PECL si la DLL manque, sinon interrupteur.
    let l = orch.extensions(&inst, &settings, &v).await.unwrap();
    match l.iter().find(|e| e.name == "xdebug").map(|e| e.state) {
        None => {
            let r = orch.install_pecl(&inst, &settings, &v, "xdebug", &AtomicBool::new(false), &|_| {}).await.unwrap_or_else(|e| panic!("{e}\n{}", e.params()));
            println!("Xdebug {} installé (PECL)", r.version);
        }
        Some(_) => {
            orch.set_extension(&inst, &settings, &v, "xdebug", true).await.unwrap();
        }
    }
    let l = orch.extensions(&inst, &settings, &v).await.unwrap();
    assert_eq!(l.iter().find(|e| e.name == "xdebug").map(|e| e.state), Some(ExtState::Active));
    let r = orch.xdebug_reglages(&inst, &settings, &v).unwrap();
    println!("réglages : {r:?}");
    assert_eq!(r.mode.as_deref(), Some("debug"));
    assert_eq!(r.demarrage, Some(xdebug::Demarrage::Toujours));

    // L'éditeur écoute sur un port libre (9003 peut être pris par un vrai VS Code).
    let port = libre();
    transaction::modify(&paths, &php.path, &v, |ini| {
        ini.set("xdebug.client_port", &port.to_string());
        Ok(())
    })
    .unwrap();
    assert_eq!(orch.xdebug_reglages(&inst, &settings, &v).unwrap().port, port);
    let ecoute = tokio::net::TcpListener::bind(("127.0.0.1", port)).await.unwrap();

    // 2. Script lancé avec les arguments de launch.json (`runtimeArgs`).
    let site = paths.www().join("debogage");
    std::fs::create_dir_all(&site).unwrap();
    let script = site.join("index.php");
    std::fs::write(&script, "<?php\n$total = 0;\nforeach ([20, 22] as $n) {\n    $total += $n;\n}\necho \"total=$total\";\n").unwrap();
    let ini = rustserv_core::php::php_ini_path(&paths, &v);
    let lj: serde_json::Value = serde_json::from_str(&xdebug::launch_json(&php.path.join("php.exe"), &ini, port, false)).unwrap();
    let mut args: Vec<String> = lj["configurations"][1]["runtimeArgs"].as_array().unwrap().iter().map(|a| a.as_str().unwrap().to_string()).collect();
    args.push(format!("-dxdebug.client_port={port}"));
    args.push(script.display().to_string());
    let processus = tokio::process::Command::new(lj["configurations"][1]["runtimeExecutable"].as_str().unwrap()).args(&args).output();
    let session = async {
        let (mut s, _) = tokio::time::timeout(Duration::from_secs(20), ecoute.accept()).await.expect("Xdebug ne s'est pas connecté").unwrap();
        let init = dbgp_lire(&mut s).await;
        assert!(init.contains("<init") && init.contains("index.php"), "{init}");
        let uri = init.split("fileuri=\"").nth(1).unwrap().split('"').next().unwrap().to_string();
        let r = dbgp_commande(&mut s, &format!("breakpoint_set -i 1 -t line -f {uri} -n 4")).await;
        assert!(r.contains("id=\""), "{r}");
        // Arrêt au 2e passage : $total vaut 20.
        let r = dbgp_commande(&mut s, "run -i 2").await;
        assert!(r.contains("status=\"break\""), "{r}");
        let r = dbgp_commande(&mut s, "run -i 3").await;
        assert!(r.contains("status=\"break\"") && r.contains("lineno=\"4\""), "{r}");
        let r = dbgp_commande(&mut s, "property_get -i 4 -n $total").await;
        assert!(r.contains("type=\"int\"") && r.contains("<![CDATA[20]]>"), "valeur de $total : {r}");
        println!("point d'arrêt ligne 4 atteint, $total = 20");
        let _ = dbgp_commande(&mut s, "breakpoint_remove -i 5 -d 1").await;
        let r = dbgp_commande(&mut s, "run -i 6").await;
        assert!(r.contains("status=\"stopping\"") || r.contains("status=\"stopped\""), "{r}");
    };
    let (sortie, ()) = tokio::join!(processus, session);
    let sortie = sortie.unwrap();
    assert_eq!(String::from_utf8_lossy(&sortie.stdout), "total=42");

    // 3. Page servie par nginx + php-cgi : Xdebug se connecte à l'éditeur à chaque requête.
    orch.start(Group::Web, &settings, &inst.installed().unwrap()).await.unwrap_or_else(|e| panic!("{e}\n{}", e.params()));
    let requete = get(settings.ports.http, "localhost", "/debogage/");
    let editeur = async {
        let (mut s, _) = tokio::time::timeout(Duration::from_secs(20), ecoute.accept()).await.expect("pas de connexion depuis php-cgi").unwrap();
        let init = dbgp_lire(&mut s).await;
        assert!(init.contains("index.php"), "{init}");
        println!("requête web : Xdebug connecté ({})", init.split("fileuri=\"").nth(1).unwrap().split('"').next().unwrap());
        let _ = dbgp_commande(&mut s, "run -i 1").await;
    };
    let ((code, corps), ()) = tokio::join!(requete, editeur);
    assert_eq!((code, corps.as_str()), (200, "total=42"));

    // 4. Mode « sur demande » : sans XDEBUG_TRIGGER, pas de connexion.
    orch.xdebug_demarrage(&inst, &settings, &v, xdebug::Demarrage::Declencheur).await.unwrap();
    assert_eq!(get(settings.ports.http, "localhost", "/debogage/").await, (200, "total=42".into()));
    assert!(tokio::time::timeout(Duration::from_millis(500), ecoute.accept()).await.is_err(), "connexion sans déclencheur");
    let requete = get(settings.ports.http, "localhost", "/debogage/?XDEBUG_TRIGGER=1");
    let editeur = async {
        let (mut s, _) = tokio::time::timeout(Duration::from_secs(20), ecoute.accept()).await.expect("pas de connexion avec XDEBUG_TRIGGER").unwrap();
        assert!(dbgp_lire(&mut s).await.contains("<init"));
        let _ = dbgp_commande(&mut s, "run -i 1").await;
    };
    let ((code, _), ()) = tokio::join!(requete, editeur);
    assert_eq!(code, 200);
    println!("mode sur demande : connexion seulement avec XDEBUG_TRIGGER");

    // Nettoyage : Xdebug désactivé (les autres tests utilisent ce PHP), réglages d'origine.
    orch.xdebug_demarrage(&inst, &settings, &v, xdebug::Demarrage::Toujours).await.unwrap();
    transaction::modify(&paths, &php.path, &v, |ini| {
        ini.set("xdebug.client_port", "9003");
        Ok(())
    })
    .unwrap();
    orch.set_extension(&inst, &settings, &v, "xdebug", false).await.unwrap();
    orch.stop(Group::Web).await.unwrap();
    orch.stop(Group::Php).await.unwrap();
    let _ = std::fs::remove_dir_all(&site);
}

/// Node.js depuis le catalogue (`target/pile-test`) : installé, présent dans le PATH du
/// terminal d'un site, `npm install` réel avec le cache npm dans le dossier Rustserv.
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn nodejs_et_npm_reels() {
    let paths = Paths::new(racine());
    paths.ensure_layout().unwrap();
    let cat = Catalog::embedded().unwrap();
    let inst = Installer::new(paths.clone()).unwrap();
    installe(&inst, &cat, "nodejs", Some("24")).await;
    let installed = inst.installed().unwrap();
    let node = installed.iter().find(|p| p.package == "nodejs").unwrap();
    println!("Node.js {} dans {}", node.version, node.path.display());
    assert!(node.path.join("node.exe").is_file() && node.path.join("npm.cmd").is_file(), "dossier de premier niveau retiré");

    let site = paths.www().join("appli-node");
    let _ = std::fs::remove_dir_all(&site);
    std::fs::create_dir_all(&site).unwrap();
    let settings = Settings::default();
    let env = Stack::new(&paths, &settings, &installed).terminal_env(Some("appli-node")).unwrap();
    let cache = paths.tmp().join("npm-cache");
    let _ = std::fs::remove_dir_all(&cache);
    let lancer = |commande: &str| {
        let o = std::process::Command::new("cmd").args(["/C", commande]).current_dir(&env.cwd).envs(env.vars.iter().map(|(k, v)| (k.as_str(), v.as_str()))).output().unwrap();
        let sortie = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
        assert!(o.status.success(), "{commande} :\n{sortie}");
        sortie.trim().to_string()
    };
    let v = lancer("node -v");
    assert_eq!(v, format!("v{}", node.version), "le node du PATH est celui de Rustserv");
    println!("node {v}, npm {}", lancer("npm -v"));
    lancer("npm init -y");
    lancer("npm install is-number@7 --no-audit --no-fund");
    assert!(site.join("node_modules").join("is-number").join("package.json").is_file());
    std::fs::write(site.join("essai.js"), "console.log(require('is-number')(42));").unwrap();
    assert_eq!(lancer("node essai.js"), "true");
    assert!(cache.is_dir(), "cache npm dans tmp/npm-cache");
    let _ = std::fs::remove_dir_all(&site);
}

/// Lit une adresse publique du tunnel (le nom DNS peut mettre quelques secondes à exister).
async fn get_public(url: &str) -> (u16, String) {
    let mut derniere = String::new();
    for _ in 0..30 {
        let c = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap();
        match c.get(url).send().await {
            Ok(r) if r.status().as_u16() != 530 && r.status().as_u16() != 502 => {
                let code = r.status().as_u16();
                let loc = r.headers().get("location").map(|v| v.to_str().unwrap_or("").to_string());
                let corps = r.text().await.unwrap_or_default();
                return (code, loc.map(|l| format!("Location: {l}\n{corps}")).unwrap_or(corps));
            }
            Ok(r) => derniere = format!("HTTP {}", r.status()),
            Err(e) => derniere = e.to_string(),
        }
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    }
    panic!("{url} injoignable : {derniere}");
}

/// Partage sur Internet (tunnel Cloudflare réel) avec nginx puis Apache : un site PHP reçoit
/// l'adresse publique en HTTPS ; un WordPress s'affiche avec des liens publics (module
/// temporaire), retiré à l'arrêt du partage.
#[tokio::test]
#[ignore]
async fn partage_sur_internet_reel() {
    use rustserv_core::creation::{self, BaseCible, Demande, Modele};
    use rustserv_core::orchestrator::{Group, Orchestrator};
    use rustserv_core::partage;
    let paths = Paths::new(racine());
    paths.ensure_layout().unwrap();
    let cat = Catalog::embedded().unwrap();
    let inst = Installer::new(paths.clone()).unwrap();
    for (id, b) in [("nginx", None), ("apache", None), ("php", Some("8.3")), ("mariadb", None), ("cloudflared", None)] {
        installe(&inst, &cat, id, b).await;
    }
    let installed = inst.installed().unwrap();
    let cloudflared = installed.iter().find(|p| p.package == "cloudflared").unwrap().path.join("cloudflared.exe");
    let mut settings = Settings::default();
    settings.ports.http = libre();
    settings.ports.mariadb = libre();
    let http = settings.ports.http;

    // Site PHP qui affiche ce qu'il reçoit.
    let site_php = paths.www().join("partage-php");
    std::fs::create_dir_all(&site_php).unwrap();
    std::fs::write(site_php.join("index.php"), "<?php echo 'HOST=' . $_SERVER['HTTP_HOST'] . ' HTTPS=' . ($_SERVER['HTTPS'] ?? '') . ' PORT=' . $_SERVER['SERVER_PORT'];").unwrap();

    // WordPress réel.
    let orch = Orchestrator::new(paths.clone(), Supervisor::new().unwrap());
    orch.start(Group::Mariadb, &settings, &installed).await.unwrap_or_else(|e| panic!("{e}\n{}", e.params()));
    let base = {
        let st = Stack::new(&paths, &settings, &installed);
        let pkg = st.default_site_db().unwrap().clone();
        BaseCible { moteur: Stack::moteur_de(&pkg), version: pkg.version.clone(), port: settings.ports.mariadb, client: st.db_client(&pkg).unwrap() }
    };
    let _ = std::fs::remove_dir_all(paths.www().join("partage-wp"));
    let _ = rustserv_core::migration::run::supprimer_base(&base.client, base.moteur, base.port, "partage_wp").await;
    let demande = Demande { nom: "partage-wp".into(), modele: Modele::Wordpress, titre: Some("Blog partagé".into()), admin: None, mot_de_passe: None, email: None, langue: Some("en".into()) };
    creation::creer(&paths, &settings, &inst, &cat, &demande, Some(&base), &format!("http://partage-wp.test:{http}"), &|_| {})
        .await
        .unwrap_or_else(|e| panic!("{e}\n{}", e.params()));
    let module = paths.www().join("partage-wp").join("wp-content").join("mu-plugins").join("rustserv-partage.php");

    for serveur in [WebServer::Nginx, WebServer::Apache] {
        settings.web_server = serveur;
        orch.start(Group::Web, &settings, &inst.installed().unwrap()).await.unwrap_or_else(|e| panic!("{serveur:?} : {e}\n{}", e.params()));

        let p = partage::demarrer(&paths, &cloudflared, "partage-php", &settings.tld, http).await.unwrap_or_else(|e| panic!("{e}\n{}", e.params()));
        let hote = p.url.trim_start_matches("https://").to_string();
        let (code, corps) = get_public(&p.url).await;
        println!("{serveur:?} {} → {code} {corps}", p.url);
        assert_eq!((code, corps.as_str()), (200, format!("HOST={hote} HTTPS=on PORT=443").as_str()));
        drop(p);
        // Accès local inchangé.
        let (_, local) = get(http, "partage-php.test", "/").await;
        // (Apache déduit le port de l'en-tête Host, envoyé ici sans port.)
        assert!(local.starts_with("HOST=partage-php.test HTTPS= PORT="), "{local}");

        let p = partage::demarrer(&paths, &cloudflared, "partage-wp", &settings.tld, http).await.unwrap_or_else(|e| panic!("{e}\n{}", e.params()));
        assert!(module.exists(), "module WordPress temporaire");
        let (code, corps) = get_public(&format!("{}/", p.url)).await;
        let hote = p.url.trim_start_matches("https://");
        println!("{serveur:?} WordPress {} → {code}, {} octets", p.url, corps.len());
        assert_eq!(code, 200, "{}", &corps[..corps.len().min(400)]);
        assert!(corps.contains("Blog partagé"), "titre absent");
        assert!(corps.contains(&format!("https://{hote}/")), "liens publics absents");
        assert!(!corps.contains("partage-wp.test"), "adresse locale restée dans la page");
        // Page d'article (permaliens) : pas de redirection vers l'adresse locale.
        assert!(paths.www().join("partage-wp").join(".htaccess").exists(), ".htaccess de WordPress (Apache)");
        let (code, corps) = get_public(&format!("{}/hello-world/", p.url)).await;
        assert_eq!(code, 200, "{}", &corps[..corps.len().min(400)]);
        drop(p);
        assert!(!module.exists(), "module retiré à l'arrêt du partage");
        // Accès local : toujours l'adresse locale.
        let local = reqwest::Client::builder().no_proxy().resolve("partage-wp.test", std::net::SocketAddr::from(([127, 0, 0, 1], http))).build().unwrap();
        let r = local.get(format!("http://partage-wp.test:{http}/")).send().await.unwrap();
        let code = r.status().as_u16();
        let corps = r.text().await.unwrap();
        assert!(code == 200 && corps.contains(&format!("http://partage-wp.test:{http}/")) && !corps.contains("trycloudflare"), "{code}");

        orch.stop(Group::Web).await.unwrap();
    }
    orch.supervisor().stop_all().await;
    let _ = rustserv_core::migration::run::supprimer_base(&base.client, base.moteur, base.port, "partage_wp").await;
    let _ = std::fs::remove_dir_all(paths.www().join("partage-wp"));
    let _ = std::fs::remove_dir_all(&site_php);
}
