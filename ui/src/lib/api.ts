// Appels au backend Rust, typés. Toute l'interface passe par ce fichier
// (jamais d'invoke() direct dans les composants) : un seul endroit à modifier
// si une commande change.

import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type { ErreurBackend } from "../i18n";

export interface AppInfo {
  version: string;
  racine: string;
}

export type Categorie = "web" | "database" | "php" | "tool";

export interface Build {
  thread_safe: boolean;
  compiler: string;
  arch: string;
}

export interface ReleaseView {
  version: string;
  branch: string;
  build: Build | null;
  installed: boolean;
  installing: boolean;
  nouveau: boolean;
}

export interface PackageView {
  id: string;
  name: string;
  category: Categorie;
  releases: ReleaseView[];
  maj: string | null;
}

export interface CatalogView {
  updated: string;
  packages: PackageView[];
  warning: ErreurBackend | null;
  derniere_verification: number | null;
}

export interface Verification {
  verifie_le: number;
  ajouts: string[];
  erreurs: [string, string][];
}

export interface InstalledPackage {
  package: string;
  version: string;
  sha256: string;
  installed_at: number;
  path: string;
}

export type InstallPhase = "telechargement" | "extraction" | "termine";

export interface InstallProgress {
  package: string;
  version: string;
  phase: InstallPhase;
  done: number;
  total: number | null;
}

// ------------------------------------------------------------ services

export type Groupe = "web" | "php" | "mariadb" | "mysql" | "postgresql" | "mail";
export type Moteur = "mariadb" | "mysql" | "postgresql";

export type EtatService =
  | { etat: "arrete" }
  | { etat: "demarrage" }
  | { etat: "en_cours"; pid: number; depuis: number }
  | { etat: "arret" }
  | { etat: "erreur"; erreur: ErreurBackend };

export interface StatusEvent {
  id: string;
  state: EtatService;
}

export interface GroupView {
  group: Groupe;
  software: string;
  version: string | null;
  installed: boolean;
  ports: number[];
  state: EtatService;
  members: StatusEvent[];
  log_file: string;
  instances: { id: string; version: string; port: number; defaut: boolean }[];
}

// ------------------------------------------------------------ réglages

export interface Settings {
  web_server: "nginx" | "apache";
  ports: { http: number; https: number; mariadb: number; mysql: number; postgresql: number; smtp: number; mail_web: number };
  versions: { nginx: string | null; apache: string | null; mariadb: string | null; mysql: string | null; postgresql: string | null; php: string | null };
  php_pool_size: number;
  /** Sites accessibles depuis les autres appareils du réseau (sinon : ce PC uniquement). */
  acces_reseau: boolean;
  /** « Tout démarrer » au lancement de Rustserv. */
  services_au_lancement: boolean;
  /** « fr », « en » ; null = langue de Windows. */
  langue: string | null;
  tld: string;
  timezone: string;
}

export interface SettingsView {
  settings: Settings;
  warning: ErreurBackend | null;
  /** Domaines de sites autorisés (le premier est recommandé). */
  tlds: string[];
}

export interface SaveResult {
  /** Le domaine des sites a changé : les domaines doivent être redéclarés dans Windows. */
  domaine_change: boolean;
  /** Des services tournent avec les anciens réglages. */
  redemarrage_requis: boolean;
}

// ------------------------------------------------------------ PHP & sites

export interface PhpVersionView {
  version: string;
  branch: string;
  active: boolean;
  default: boolean;
  pinned: boolean;
  running: boolean;
  ports: number[];
  update: string | null;
  sites: string[];
  ini: string;
}

export interface PhpView {
  versions: PhpVersionView[];
  last_check: number | null;
}

export interface MigrationReport {
  ini_repris: boolean;
  dll_copiees: string[];
}

// ------------------------------------------------------------ démarrage avec Windows

export interface DemarrageWindows {
  actif: boolean;
  /** Inscrit avec un autre exécutable (autre copie de Rustserv). */
  autre_chemin: string | null;
  exe: string;
}

// ------------------------------------------------------------ Xdebug

export type DemarrageXdebug = "toujours" | "declencheur";

export interface ReglagesXdebug {
  mode: string | null;
  /** null : valeur réglée à la main (ni « yes » ni « trigger »). */
  demarrage: DemarrageXdebug | null;
  port: number;
}

export interface ConfigVscode {
  fichier: string;
  /** false : un launch.json personnel existait déjà (laissé intact) ; `contenu` est à copier. */
  ecrit: boolean;
  contenu: string;
}

// ------------------------------------------------------------ sauvegardes de bases

export interface Sauvegarde {
  fichier: string;
  chemin: string;
  /** Secondes depuis 1970 (UTC). */
  date: number;
  moteur: Moteur;
  branche: string;
  genre: "manuelle" | "auto";
  base: string;
  taille: number;
}

export interface SauvegardesSite {
  /** Base lue dans la configuration du site (null : rien à sauvegarder). */
  base: string | null;
  /** « MariaDB 12.3 ». */
  instance: string | null;
  dossier: string;
  sauvegardes: Sauvegarde[];
}

// ------------------------------------------------------------ création de site

export type ModeleSite = "wordpress" | "laravel" | "symfony" | "vide";
export type EtapeCreation = "outils" | "base" | "telechargement" | "configuration" | "installation";

export interface DemandeCreation {
  nom: string;
  modele: ModeleSite;
  /** WordPress uniquement (vide = valeur par défaut). */
  titre?: string;
  admin?: string;
  mot_de_passe?: string;
  email?: string;
  /** Langue de l'interface : WordPress est installé dans cette langue. */
  langue?: string;
}

export interface ResultatCreation {
  site: string;
  dossier: string;
  url: string;
  base: string | null;
  admin_url: string | null;
  admin: string | null;
  mot_de_passe: string | null;
}

/** Configuration personnalisée d'un site (etc/<serveur>/sites/<site>.conf). */
export interface SiteConfig {
  serveur: "nginx" | "apache";
  chemin: string;
  contenu: string;
}

export interface SiteView {
  name: string;
  host: string;
  dir: string;
  root: string;
  php_choice: string | null;
  php_version: string | null;
  php_missing: boolean;
  local_url: string;
  wordpress: boolean;
  /** Base choisie (« mysql:8.4 », null = par défaut), moteur et version réellement utilisés. */
  db_choice: string | null;
  db_moteur: Moteur | null;
  db_version: string | null;
  /** Base réellement utilisée, au format d'un choix (« mariadb:12.3 »). */
  db_actuel: string | null;
  /** Le site suit la base par défaut (aucun choix enregistré). */
  db_defaut: boolean;
  /** Type de site reconnu (WordPress, Laravel…). */
  type_site: TypeDetecte | null;
}

/** Type de site reconnu d'après ses fichiers (logo affiché dans la page Sites). */
export interface TypeDetecte {
  framework: string;
  version: string | null;
}

/** Changement de PHP d'un site : extensions à activer / installer dans la version visée. */
export interface PlanPhp {
  de: string | null;
  vers: string;
  a_activer: string[];
  absentes: { nom: string; pecl: boolean }[];
}

/** Rapport d'une conversion MariaDB / MySQL ↔ PostgreSQL. */
export interface RapportConversion {
  tables: { nom: string; lignes: number }[];
  avertissements: { code: string; params: Record<string, unknown> }[];
  non_convertis: { vues: string[]; procedures: string[]; declencheurs: string[]; evenements: string[] };
  secondes: number;
}

/** Version installée d'un moteur de bases de données. */
export interface BaseVersion {
  moteur: Moteur;
  branch: string;
  version: string;
  port: number;
  /** Version par défaut de ce moteur (port des réglages). */
  defaut: boolean;
  /** Valeur à enregistrer pour un site (« mysql:8.4 »). */
  choix: string;
}

/** Nom affiché d'un moteur. */
export function nomMoteur(m: string | null | undefined): string {
  return m === "mysql" ? "MySQL" : m === "postgresql" ? "PostgreSQL" : "MariaDB";
}

// ------------------------------------------------------------ extensions

export type EtatExtension = "active" | "inactive" | "integree" | "erreur";

export interface ExtensionInfo {
  name: string;
  state: EtatExtension;
  zend: boolean;
  description: string | null;
  dependances: string[];
  requiert: string | null;
  erreur: string | null;
  pecl: string | null;
}

export interface PeclEntry {
  name: string;
  description: string | null;
}

export interface PeclRecord {
  version: string;
  url: string;
  sha256: string;
  files: string[];
}

export interface Profile {
  id: string;
  nom: string;
  description: string;
  extensions: string[];
  pecl: string[];
  ini: Record<string, string>;
}

export interface ProfilePlan {
  profil: string;
  deja_ok: string[];
  a_activer: string[];
  a_telecharger: string[];
  reglages: { cle: string; avant: string | null; apres: string }[];
  indisponibles: string[];
}

export interface ProfileResult {
  plan: ProfilePlan;
  echecs_pecl: [string, ErreurBackend][];
}

// ------------------------------------------------------------ domaines, HTTPS, terminal

export interface HostsStatus {
  declares: string[];
  manquants: string[];
  en_trop: string[];
}

export interface CaInfo {
  nom: string;
  cree_le: number;
  expire_le: number;
  empreinte: string;
  /** Limitée aux domaines locaux (CA créées depuis l'audit de sécurité). */
  restreinte: boolean;
}

export interface SslStatus {
  ca: CaInfo | null;
  installee: boolean;
  ca_pem: string;
}

export interface TerminalInfo {
  id: number;
  cwd: string;
  php: string | null;
}

// ------------------------------------------------------------ compatibilité

export type TypeTest = "phpunit" | "pest" | "script";
export type StatutTest = "reussi" | "echec" | "erreur" | "delai_depasse" | "annule";

export interface RunResult {
  version: string;
  statut: StatutTest;
  code: number | null;
  duree_ms: number;
  sortie: string;
  resume: { tests: number; assertions: number; echecs: number; erreurs: number; ignores: number } | null;
  empreinte: string;
}

export interface ToolsStatus {
  installes: boolean;
  phpcs: string | null;
  phpcompatibility: string | null;
  phpstan: string | null;
}

export interface RapportMessage {
  ligne: number;
  gravite: "erreur" | "avertissement";
  message: string;
  regle: string | null;
}

export interface Rapport {
  outil: string;
  cible: string;
  erreurs: number;
  avertissements: number;
  fichiers: { chemin: string; messages: RapportMessage[] }[];
  general: string[];
  duree_ms: number;
}

// ------------------------------------------------------------ import Laragon / WAMP

export type SourceKind = "laragon" | "wamp";
export type TypeSite = "wordpress" | "laravel" | "autre";

export interface Detection {
  sources: { kind: SourceKind; root: string; php: string | null; serveurs: { label: string; bases: string[] }[] }[];
  sites: {
    source: SourceKind;
    nom: string;
    dossier: string;
    type_site: TypeSite;
    base: string | null;
    base_trouvee: boolean;
    nom_propose: string;
  }[];
  existants: string[];
}

export interface ImportItem {
  source: SourceKind;
  dossier: string;
  nom: string;
  type_site: TypeSite;
  base: string | null;
  php: string | null;
  convertir_url: boolean;
  mariadb: string | null;
}

export interface ResultatImport {
  nom: string;
  ok: boolean;
  erreur: ErreurBackend | null;
  base: string | null;
  ancienne_url: string | null;
  nouvelle_url: string | null;
}

export interface ProgressionImport {
  site: string;
  etape: "preparation" | "export" | "copie" | "import" | "configuration" | "adresses" | "termine" | "erreur";
  detail: string;
}

/** Site partagé sur Internet (tunnel Cloudflare). */
export interface EtatPartage {
  site: string;
  url: string;
  /** Horodatage Unix du démarrage. */
  depuis: number;
}

export const api = {
  migrationDetect: () => invoke<Detection>("migration_detect"),
  siteWpFix: (site: string) => invoke<{ ancienne: string | null; nouvelle: string }>("site_wp_fix", { site }),
  migrationRun: (items: ImportItem[]) => invoke<ResultatImport[]>("migration_run", { items }),
  onMigration: (cb: (p: ProgressionImport) => void): Promise<UnlistenFn> =>
    listen<ProgressionImport>("migration-progress", (e) => cb(e.payload)),

  compatToolsStatus: () => invoke<ToolsStatus>("compat_tools_status"),
  compatCancel: () => invoke<void>("compat_cancel"),
  compatToolsInstall: () => invoke<ToolsStatus>("compat_tools_install"),
  compatRun: (site: string, kind: TypeTest, script: string | null, versions: string[]) =>
    invoke<RunResult[]>("compat_run", { site, kind, script, versions }),
  compatInstallFramework: (site: string, kind: TypeTest, versions: string[]) =>
    invoke<string>("compat_install_framework", { site, kind, versions }),
  compatPhpcs: (site: string, min: string, max: string | null) => invoke<Rapport>("compat_phpcs", { site, min, max }),
  compatPhpstan: (site: string, niveau: number, cible: string) => invoke<Rapport>("compat_phpstan", { site, niveau, cible }),

  hostsStatus: () => invoke<HostsStatus>("hosts_status"),
  hostsSync: () => invoke<HostsStatus>("hosts_sync"),
  sitesRefresh: () => invoke<void>("sites_refresh"),
  sslStatus: () => invoke<SslStatus>("ssl_status"),
  sslEnable: () => invoke<SslStatus>("ssl_enable"),
  sslDisable: () => invoke<SslStatus>("ssl_disable"),
  terminalOpen: (site: string | null, cols: number, rows: number) =>
    invoke<TerminalInfo>("terminal_open", { site, cols, rows }),
  terminalWrite: (id: number, data: string) => invoke<void>("terminal_write", { id, data }),
  terminalResize: (id: number, cols: number, rows: number) => invoke<void>("terminal_resize", { id, cols, rows }),
  terminalClose: (id: number) => invoke<void>("terminal_close", { id }),
  onTerminalOutput: (cb: (e: { id: number; data: string }) => void): Promise<UnlistenFn> =>
    listen<{ id: number; data: string }>("terminal-output", (e) => cb(e.payload)),
  onTerminalExit: (cb: (id: number) => void): Promise<UnlistenFn> => listen<number>("terminal-exit", (e) => cb(e.payload)),

  phpExtensions: (version: string) => invoke<ExtensionInfo[]>("php_extensions", { version }),
  phpExtensionSet: (version: string, name: string, enabled: boolean) =>
    invoke<void>("php_extension_set", { version, name, enabled }),
  peclList: () => invoke<PeclEntry[]>("php_pecl_list"),
  peclInstall: (version: string, name: string) => invoke<PeclRecord>("php_pecl_install", { version, name }),
  profiles: () => invoke<Profile[]>("php_profiles"),
  profilePlan: (version: string, profile: string) => invoke<ProfilePlan>("php_profile_plan", { version, profile }),
  profileApply: (version: string, profile: string) => invoke<ProfileResult>("php_profile_apply", { version, profile }),
  openPath: (path: string) => invoke<void>("open_path", { path }),

  phpOverview: () => invoke<PhpView>("php_overview"),
  phpSetDefault: (branch: string) => invoke<void>("php_set_default", { branch }),
  phpPin: (branch: string, version: string | null) => invoke<void>("php_pin", { branch, version }),
  phpCheckUpdates: () => invoke<string[]>("php_check_updates"),
  phpUpgrade: (branch: string, keepOld: boolean) => invoke<MigrationReport>("php_upgrade", { branch, keepOld }),
  sitesList: () => invoke<SiteView[]>("sites_list"),
  demarrageWindowsGet: () => invoke<DemarrageWindows>("demarrage_windows_get"),
  demarrageWindowsSet: (actif: boolean) => invoke<DemarrageWindows>("demarrage_windows_set", { actif }),
  xdebugGet: (version: string) => invoke<ReglagesXdebug>("php_xdebug_get", { version }),
  xdebugDemarrage: (version: string, demarrage: DemarrageXdebug) => invoke<void>("php_xdebug_demarrage", { version, demarrage }),
  siteVscodeDebug: (site: string, langue: string) => invoke<ConfigVscode>("site_vscode_debug", { site, langue }),
  sitePartages: () => invoke<EtatPartage[]>("site_partages"),
  sitePartager: (site: string) => invoke<EtatPartage>("site_partager", { site }),
  sitePartageArreter: (site: string) => invoke<void>("site_partage_arreter", { site }),
  siteBackups: (site: string) => invoke<SauvegardesSite>("site_backups", { site }),
  siteBackup: (site: string) => invoke<Sauvegarde>("site_backup", { site }),
  /** Renvoie la sauvegarde automatique de l'état précédent (null si la base n'existait pas). */
  siteRestore: (site: string, fichier: string) => invoke<Sauvegarde | null>("site_restore", { site, fichier }),
  siteBackupDelete: (site: string, fichier: string) => invoke<void>("site_backup_delete", { site, fichier }),
  /** `php` : branche (null = défaut) ; `base` : choix « mariadb:11.4 » (null = défaut). */
  siteCreate: (demande: DemandeCreation, php: string | null, base: string | null) =>
    invoke<ResultatCreation>("site_create", { demande, php, base }),
  onCreation: (cb: (e: EtapeCreation) => void): Promise<UnlistenFn> => listen<EtapeCreation>("creation-progress", (e) => cb(e.payload)),
  /** `site` = nom du site, ou `_localhost` pour la page d'accueil. */
  siteConfigGet: (site: string) => invoke<SiteConfig>("site_config_get", { site }),
  siteConfigSave: (site: string, contenu: string) => invoke<void>("site_config_save", { site, contenu }),
  siteSetPhp: (site: string, branch: string | null) => invoke<void>("site_set_php", { site, branch }),
  sitePhpPlan: (site: string, branche: string | null) => invoke<PlanPhp>("site_php_plan", { site, branche }),

  servicesOverview: () => invoke<GroupView[]>("services_overview"),
  serviceStart: (group: Groupe) => invoke<void>("service_start", { group }),
  serviceStop: (group: Groupe) => invoke<void>("service_stop", { group }),
  serviceRestart: (group: Groupe) => invoke<void>("service_restart", { group }),
  startAll: () => invoke<void>("services_start_all"),
  stopAll: () => invoke<void>("services_stop_all"),
  restartAll: () => invoke<Groupe[]>("services_restart_all"),
  adminerOpen: (port: number | null = null, moteur: Moteur | null = null) => invoke<string>("adminer_open", { port, moteur }),
  basesVersions: () => invoke<BaseVersion[]>("bases_versions"),
  siteSetBase: (site: string, choix: string | null) =>
    invoke<{ base: string | null; de: string; vers: string; port: number; copiee: boolean; rapport: RapportConversion | null }>("site_set_base", { site, choix }),
  restartPending: () => invoke<boolean>("services_restart_pending"),
  serviceLog: (group: Groupe) => invoke<string>("service_log", { group }),
  onServiceStatus: (cb: (e: StatusEvent) => void): Promise<UnlistenFn> =>
    listen<StatusEvent>("service-status", (e) => cb(e.payload)),
  settingsGet: () => invoke<SettingsView>("settings_get"),
  settingsSave: (settings: Settings) => invoke<SaveResult>("settings_save", { settings }),

  appInfo: () => invoke<AppInfo>("app_info"),
  catalogList: () => invoke<CatalogView>("catalog_list"),
  catalogCheckUpdates: () => invoke<Verification>("catalog_check_updates"),
  onCatalogUpdated: (cb: (v: Verification) => void): Promise<UnlistenFn> =>
    listen<Verification>("catalog-updated", (e) => cb(e.payload)),
  install: (pkg: string, version: string) =>
    invoke<InstalledPackage>("catalog_install", { package: pkg, version }),
  cancel: (pkg: string, version: string) => invoke<void>("catalog_cancel", { package: pkg, version }),
  uninstall: (pkg: string, version: string) => invoke<void>("catalog_uninstall", { package: pkg, version }),
  installedList: () => invoke<InstalledPackage[]>("installed_list"),
  onInstallProgress: (cb: (p: InstallProgress) => void): Promise<UnlistenFn> =>
    listen<InstallProgress>("install-progress", (e) => cb(e.payload)),
};
