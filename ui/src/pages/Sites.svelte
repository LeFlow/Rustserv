<!--
  Page Sites : chaque dossier de www/ est un site.
  - domaines .test : déclarés dans le fichier hosts de Windows (fenêtre administrateur) ;
  - HTTPS : autorité de certification locale approuvée par Windows ;
  - version de PHP par site, ouverture dans le navigateur, terminal dans le dossier.
-->
<script lang="ts">
  import { onMount } from "svelte";
  import { openUrl } from "@tauri-apps/plugin-opener";
  import { langue, t, tErreur } from "../i18n";
  import { api, nomMoteur, type BaseVersion, type ConfigVscode, type HostsStatus, type PhpVersionView, type PlanPhp, type Rapport, type RapportConversion, type SiteConfig, type SiteView, type SslStatus } from "../lib/api";
  import LogoSite from "../components/LogoSite.svelte";
  import { nouveauTerminal } from "../lib/terminaux.svelte";
  import Import from "./Import.svelte";
  import NouveauSite from "./NouveauSite.svelte";
  import Sauvegardes from "./Sauvegardes.svelte";
  import Partage from "./Partage.svelte";

  let { allerAuTerminal }: { allerAuTerminal: () => void } = $props();

  let sites = $state<SiteView[]>([]);
  let branches = $state<string[]>([]);
  let defaut = $state<PhpVersionView | null>(null);
  let hosts = $state<HostsStatus | null>(null);
  let ssl = $state<SslStatus | null>(null);
  let ports = $state({ http: 80, https: 443 });
  let erreur = $state<string | null>(null);
  let info = $state<string | null>(null);
  let occupe = $state<Record<string, boolean>>({});
  let importOuvert = $state(false);
  let creationOuverte = $state(false);
  /** Site dont les sauvegardes de base sont affichées. */
  let sauvegardesDe = $state<string | null>(null);
  /** Site dont le dialogue de partage est ouvert, et sites actuellement partagés. */
  let partageDe = $state<SiteView | null>(null);
  let partages = $state<Record<string, string>>({});

  async function chargerPartages() {
    partages = Object.fromEntries((await api.sitePartages().catch(() => [])).map((p) => [p.site, p.url]));
  }
  /** Résultat de « Déboguer avec VS Code » (launch.json). */
  let vscode = $state<{ site: string; c: ConfigVscode } | null>(null);

  async function configurerVscode(site: string) {
    menuOuvert = null;
    try {
      vscode = { site, c: await api.siteVscodeDebug(site, langue()) };
    } catch (e) {
      erreur = tErreur(e);
    }
  }
  let bases = $state<BaseVersion[]>([]);
  /** Base par défaut des sites sans choix (MariaDB par défaut, sinon MySQL, sinon PostgreSQL). */
  const baseDefaut = $derived((["mariadb", "mysql", "postgresql"] as const).map((m) => bases.find((b) => b.moteur === m && b.defaut)).find((b) => b));
  /** Site dont le menu « Ouvrir » est déplié (un seul à la fois). */
  let menuOuvert = $state<string | null>(null);

  function ouvrir(url: string) {
    menuOuvert = null;
    openUrl(url);
  }

  // ------------------------------------------------------------ changement de PHP
  /** Version de PHP choisie dans la liste, par site ("" = PHP par défaut). */
  let ciblesPhp = $state<Record<string, string>>({});
  /** Changement de PHP en attente de confirmation (plan des extensions, vérification du code). */
  let changementPhp = $state<{
    site: SiteView;
    choix: string;
    plan: PlanPhp | null;
    erreur: string | null;
    activer: boolean;
    installer: boolean;
    verification: Rapport | null;
    verifEnCours: boolean;
    verifErreur: string | null;
  } | null>(null);

  const libellePhp = (choix: string) => (choix === "" ? t("sites.php_defaut", { version: defaut?.branch ?? "—" }) : `PHP ${choix}`);

  async function demanderChangementPhp(s: SiteView) {
    const choix = ciblesPhp[s.name] ?? "";
    changementPhp = { site: s, choix, plan: null, erreur: null, activer: true, installer: true, verification: null, verifEnCours: false, verifErreur: null };
    try {
      const plan = await api.sitePhpPlan(s.name, choix === "" ? null : choix);
      if (changementPhp?.site.name === s.name) changementPhp.plan = plan;
    } catch (e) {
      if (changementPhp) changementPhp.erreur = tErreur(e);
    }
  }

  /** Analyse PHPCompatibility du site pour la version visée (facultative). */
  async function verifierCode() {
    const c = changementPhp;
    if (!c?.plan) return;
    const branche = c.plan.vers.split(".").slice(0, 2).join(".");
    c.verifEnCours = true;
    c.verifErreur = null;
    try {
      c.verification = await api.compatPhpcs(c.site.name, branche, branche);
    } catch (e) {
      c.verifErreur = tErreur(e);
    } finally {
      c.verifEnCours = false;
    }
  }

  function changerPhp() {
    const c = changementPhp;
    if (!c?.plan) return;
    changementPhp = null;
    const plan = c.plan;
    executer(c.site.name, async () => {
      const echecs: string[] = [];
      if (c.activer) {
        for (const ext of plan.a_activer) {
          await api.phpExtensionSet(plan.vers, ext, true).catch((e) => echecs.push(`${ext} : ${tErreur(e)}`));
        }
      }
      if (c.installer) {
        for (const ext of plan.absentes.filter((x) => x.pecl)) {
          await api.peclInstall(plan.vers, ext.nom).catch((e) => echecs.push(`${ext.nom} : ${tErreur(e)}`));
        }
      }
      await api.siteSetPhp(c.site.name, c.choix === "" ? null : c.choix);
      const ok = t("sites.php_change", { site: c.site.name, version: plan.vers });
      return echecs.length ? `${ok}
${t("sites.php_echecs", { liste: echecs.join(" ; ") })}` : ok;
    });
  }

  // ------------------------------------------------------------ migration de base
  /** Base cible choisie dans la liste, par site (par défaut : la base actuelle). */
  let cibles = $state<Record<string, string>>({});
  /** Migration en attente de confirmation. */
  let confirmation = $state<{ site: SiteView; cible: BaseVersion } | null>(null);
  /** Rapport de la dernière conversion vers / depuis PostgreSQL. */
  let rapport = $state<{ site: string; de: string; vers: string; r: RapportConversion } | null>(null);

  const libelleBase = (choix: string | null) => {
    const b = bases.find((x) => x.choix === choix);
    return b ? `${nomMoteur(b.moteur)} ${b.branch}` : (choix ?? "—");
  };
  const moteurDe = (choix: string | null) => choix?.split(":")[0] ?? null;
  /** Changement de famille (MariaDB / MySQL ↔ PostgreSQL) : conversion des données. */
  const estConversion = (s: SiteView, cible: BaseVersion) => (moteurDe(s.db_actuel) === "postgresql") !== (cible.moteur === "postgresql");

  function demanderMigration(s: SiteView) {
    const cible = bases.find((b) => b.choix === cibles[s.name]);
    if (cible && cible.choix !== s.db_actuel) confirmation = { site: s, cible };
  }

  function migrer() {
    if (!confirmation) return;
    const { site: s, cible } = confirmation;
    confirmation = null;
    rapport = null;
    executer("db-" + s.name, async () => {
      const r = await api.siteSetBase(s.name, cible.choix);
      if (r.rapport) rapport = { site: s.name, de: r.de, vers: r.vers, r: r.rapport };
      if (r.de === r.vers) return t("sites.db_inchange", { site: s.name });
      if (r.copiee) return t("sites.db_deplacee", { site: s.name, base: r.base ?? "", de: r.de, vers: r.vers, port: r.port });
      if (r.rapport) return t("sites.db_convertie", { site: s.name, base: r.base ?? "", de: r.de, vers: r.vers, port: r.port });
      if (r.base) return t("sites.db_vide", { site: s.name, base: r.base, vers: r.vers, port: r.port });
      return t("sites.db_sans_base", { site: s.name, vers: r.vers });
    });
  }

  async function charger() {
    try {
      const [s, php, h, c, r, m] = await Promise.all([api.sitesList(), api.phpOverview(), api.hostsStatus(), api.sslStatus(), api.settingsGet(), api.basesVersions()]);
      bases = m;
      sites = s;
      // Chaque liste revient sur la base actuelle du site.
      cibles = Object.fromEntries(s.map((x) => [x.name, x.db_actuel ?? ""]));
      ciblesPhp = Object.fromEntries(s.map((x) => [x.name, x.php_choice ?? ""]));
      branches = php.versions.filter((v) => v.active).map((v) => v.branch);
      defaut = php.versions.find((v) => v.default) ?? null;
      hosts = h;
      ssl = c;
      ports = { http: r.settings.ports.http, https: r.settings.ports.https };
    } catch (e) {
      erreur = tErreur(e);
    }
  }

  onMount(() => {
    charger();
    chargerPartages();
  });

  async function executer(cle: string, f: () => Promise<string | void>) {
    erreur = info = null;
    occupe[cle] = true;
    try {
      const m = await f();
      if (m) info = m;
    } catch (e) {
      erreur = tErreur(e);
    } finally {
      occupe[cle] = false;
      await charger();
    }
  }

  const declare = (s: SiteView) => hosts?.declares.includes(s.host) ?? false;
  const httpsActif = $derived(!!ssl?.ca && ssl.installee);
  const suffixe = (port: number, defautPort: number) => (port === defautPort ? "" : `:${port}`);
  const urlSite = (s: SiteView, https: boolean) =>
    https ? `https://${s.host}${suffixe(ports.https, 443)}/` : `http://${s.host}${suffixe(ports.http, 80)}/`;
  const aDeclarer = $derived((hosts?.manquants.length ?? 0) + (hosts?.en_trop.length ?? 0));

  // ------------------------------------------------------------ configuration nginx / Apache
  /** Nom réservé à la page d'accueil (http://localhost/). */
  const LOCALHOST = "_localhost";
  let config = $state<{ site: string; c: SiteConfig; texte: string; erreur: string | null; enCours: boolean } | null>(null);

  async function ouvrirConfig(site: string) {
    menuOuvert = null;
    try {
      const c = await api.siteConfigGet(site);
      config = { site, c, texte: c.contenu, erreur: null, enCours: false };
    } catch (e) {
      erreur = tErreur(e);
    }
  }

  async function enregistrerConfig() {
    if (!config) return;
    const cfg = config;
    cfg.enCours = true;
    cfg.erreur = null;
    try {
      await api.siteConfigSave(cfg.site, cfg.texte);
      config = null;
      info = t(cfg.texte.trim() ? "sites.config_ok" : "sites.config_retiree", { site: nomConfig(cfg.site) });
    } catch (e) {
      cfg.erreur = tErreur(e);
    } finally {
      cfg.enCours = false;
    }
  }

  const nomConfig = (site: string) => (site === LOCALHOST ? "localhost" : site);

  function terminal(s: SiteView) {
    nouveauTerminal(s.name, `${s.name} (PHP ${s.php_version ?? "—"})`);
    allerAuTerminal();
  }
</script>

<div class="barre">
  <button class="primaire" onclick={() => { creationOuverte = true; importOuvert = false; }}>＋ {t("creation.ouvrir")}</button>
  <button disabled={occupe.refresh} onclick={() => executer("refresh", async () => { await api.sitesRefresh(); return t("sites.actualise"); })}>⟳ {t("sites.actualiser")}</button>
  <button onclick={() => (importOuvert = true)}>⬇ {t("import.ouvrir")}</button>
  <button title={t("sites.config_localhost_aide")} onclick={() => ouvrirConfig(LOCALHOST)}>⚙ {t("sites.config_localhost")}</button>
  <span class="muted petit">{t("sites.aide")}</span>
</div>

{#if creationOuverte}
  <NouveauSite fermer={() => (creationOuverte = false)} termine={charger} />
{/if}

{#if importOuvert}
  <Import fermer={() => (importOuvert = false)} termine={charger} />
{/if}

<svelte:window onclick={() => (menuOuvert = null)} />

{#if erreur}<pre class="erreur">{erreur}</pre>{/if}
{#if info}<p class="info">{info}</p>{/if}

<!-- Domaines .test -->
{#if hosts && aDeclarer > 0}
  <div class="bandeau">
    <div>
      <strong>{t("sites.hosts_titre", { n: aDeclarer })}</strong>
      <div class="petit">
        {#if hosts.manquants.length}{t("sites.hosts_ajout", { liste: hosts.manquants.join(", ") })}{/if}
        {#if hosts.en_trop.length}{t("sites.hosts_retrait", { liste: hosts.en_trop.join(", ") })}{/if}
      </div>
      <div class="muted petit">{t("sites.hosts_uac")}</div>
    </div>
    <button class="primaire" disabled={occupe.hosts} onclick={() => executer("hosts", async () => { await api.hostsSync(); return t("sites.hosts_ok"); })}>
      🛡 {occupe.hosts ? t("sites.hosts_attente") : t("sites.hosts_bouton")}
    </button>
  </div>
{/if}

<!-- HTTPS -->
{#if ssl}
  <div class="carte https">
    {#if httpsActif}
      <div>
        <strong>🔒 {t("sites.https_actif")}</strong>
        <div class="muted petit">{t("sites.https_ca", { nom: ssl.ca?.nom ?? "" })}</div>
        {#if ssl.ca && !ssl.ca.restreinte}<div class="avert petit">⚠ {t("sites.https_ancienne_ca")}</div>{/if}
      </div>
      <button class="danger" disabled={occupe.ssl} onclick={() => executer("ssl", async () => { await api.sslDisable(); return t("sites.https_desactive"); })}>{t("sites.https_desactiver")}</button>
    {:else}
      <div>
        <strong>{t("sites.https_titre")}</strong>
        <div class="muted petit">{t("sites.https_explication")}</div>
      </div>
      <button class="primaire" disabled={occupe.ssl} onclick={() => executer("ssl", async () => { await api.sslEnable(); return t("sites.https_ok"); })}>
        🔒 {occupe.ssl ? t("sites.https_attente") : t("sites.https_activer")}
      </button>
    {/if}
  </div>
{/if}

{#if rapport}
  <!-- Rapport de conversion vers / depuis PostgreSQL. -->
  <section class="carte rapport">
    <div class="rapport-tete">
      <strong>{t("sites.rapport_titre", { site: rapport.site, de: rapport.de, vers: rapport.vers })}</strong>
      <button class="lien" onclick={() => (rapport = null)}>✕ {t("sites.fermer")}</button>
    </div>
    <p>{t("sites.rapport_resume", { tables: rapport.r.tables.length, lignes: rapport.r.tables.reduce((n, x) => n + x.lignes, 0), secondes: rapport.r.secondes })}</p>
    {#if rapport.r.avertissements.length}
      <p class="avert">{t("sites.rapport_avertissements")}</p>
      <ul>{#each rapport.r.avertissements as a}<li>{t(`conversion.avert.${a.code}`, a.params)}</li>{/each}</ul>
    {/if}
    {#each ["vues", "procedures", "declencheurs", "evenements"] as const as k}
      {#if rapport.r.non_convertis[k].length}
        <p class="avert">{t(`conversion.non_convertis.${k}`, { liste: rapport.r.non_convertis[k].join(", ") })}</p>
      {/if}
    {/each}
    {#if !rapport.r.avertissements.length && !Object.values(rapport.r.non_convertis).some((l) => l.length)}
      <p class="info">{t("sites.rapport_parfait")}</p>
    {/if}
    <details>
      <summary class="muted">{t("sites.rapport_tables")}</summary>
      <ul class="mono petit">{#each rapport.r.tables as tb}<li>{tb.nom} : {tb.lignes}</li>{/each}</ul>
    </details>
  </section>
{/if}

{#if changementPhp}
  {@const c = changementPhp}
  <!-- Confirmation du changement de PHP : extensions et vérification facultative du code. -->
  <div class="voile" role="presentation" onclick={() => (changementPhp = null)}>
    <div class="dialogue carte" role="dialog" aria-modal="true" tabindex="-1" onclick={(e) => e.stopPropagation()} onkeydown={(e) => e.key === "Escape" && (changementPhp = null)}>
      <h3>{t("sites.php_titre", { site: c.site.name })}</h3>
      {#if c.erreur}
        <pre class="erreur">{c.erreur}</pre>
      {:else if !c.plan}
        <p class="muted">{t("sites.php_analyse")}</p>
      {:else}
        <p><strong>PHP {c.plan.de ?? "—"}</strong> → <strong>PHP {c.plan.vers}</strong></p>
        {#if c.plan.a_activer.length}
          <label class="case"><input type="checkbox" bind:checked={c.activer} /> {t("sites.php_activer", { version: c.plan.vers, liste: c.plan.a_activer.join(", ") })}</label>
        {/if}
        {#if c.plan.absentes.some((x) => x.pecl)}
          <label class="case"><input type="checkbox" bind:checked={c.installer} /> {t("sites.php_installer", { liste: c.plan.absentes.filter((x) => x.pecl).map((x) => x.nom).join(", ") })}</label>
        {/if}
        {#if c.plan.absentes.some((x) => !x.pecl)}
          <p class="avert">{t("sites.php_indisponibles", { version: c.plan.vers, liste: c.plan.absentes.filter((x) => !x.pecl).map((x) => x.nom).join(", ") })}</p>
        {/if}
        {#if !c.plan.a_activer.length && !c.plan.absentes.length}
          <p class="info">{t("sites.php_extensions_ok")}</p>
        {/if}

        <!-- Vérification facultative du code (PHPCompatibility). -->
        <div class="verif">
          {#if c.verification}
            {@const v = c.verification}
            <p class={v.erreurs ? "avert" : "info"}>{t("sites.php_verif_resultat", { erreurs: v.erreurs, avertissements: v.avertissements, version: c.plan.vers.split(".").slice(0, 2).join(".") })}</p>
            {#if v.fichiers.length}
              <ul class="mono petit">
                {#each v.fichiers.flatMap((f) => f.messages.filter((m) => m.gravite === "erreur").map((m) => ({ f: f.chemin, m }))).slice(0, 5) as x}
                  <li>{x.f}:{x.m.ligne} — {x.m.message}</li>
                {/each}
              </ul>
              <p class="muted petit">{t("sites.php_verif_detail")}</p>
            {/if}
          {:else if c.verifErreur}
            <pre class="erreur">{c.verifErreur}</pre>
          {:else}
            <button disabled={c.verifEnCours} onclick={verifierCode}>🔍 {c.verifEnCours ? t("sites.php_verif_en_cours") : t("sites.php_verifier")}</button>
            <span class="muted petit">{t("sites.php_verif_aide")}</span>
          {/if}
        </div>
      {/if}
      <div class="dialogue-boutons">
        <button onclick={() => (changementPhp = null)}>{t("sites.annuler")}</button>
        <button class="primaire" disabled={!c.plan} onclick={changerPhp}>{t("sites.php_changer")}</button>
      </div>
    </div>
  </div>
{/if}

{#if partageDe}
  <Partage site={partageDe.name} wordpress={partageDe.wordpress} fermer={() => (partageDe = null)} change={chargerPartages} />
{/if}

{#if sauvegardesDe}
  <Sauvegardes site={sauvegardesDe} fermer={() => (sauvegardesDe = null)} />
{/if}

{#if config}
  {@const cfg = config}
  <!-- Configuration nginx / Apache personnalisée du site, validée par le serveur avant application. -->
  <div class="voile" role="presentation" onclick={() => !cfg.enCours && (config = null)}>
    <div class="dialogue carte config" role="dialog" aria-modal="true" tabindex="-1" onclick={(e) => e.stopPropagation()} onkeydown={(e) => e.key === "Escape" && !cfg.enCours && (config = null)}>
      <h3>{t("sites.config_titre", { site: nomConfig(cfg.site), serveur: cfg.c.serveur === "nginx" ? "nginx" : "Apache" })}</h3>
      <p class="muted petit">{t(cfg.c.serveur === "nginx" ? "sites.config_aide_nginx" : "sites.config_aide_apache")}</p>
      <textarea class="mono" spellcheck="false" bind:value={cfg.texte} placeholder={t(cfg.c.serveur === "nginx" ? "sites.config_exemple_nginx" : "sites.config_exemple_apache")}></textarea>
      <p class="muted petit mono">{cfg.c.chemin}</p>
      {#if cfg.erreur}<pre class="erreur">{cfg.erreur}</pre>{/if}
      <div class="dialogue-boutons">
        <button disabled={cfg.enCours} onclick={() => (config = null)}>{t("sites.annuler")}</button>
        <button class="primaire" disabled={cfg.enCours} onclick={enregistrerConfig}>{cfg.enCours ? t("sites.config_verification") : t("sites.config_enregistrer")}</button>
      </div>
    </div>
  </div>
{/if}

{#if vscode}
  {@const v = vscode}
  <!-- Configuration de débogage VS Code du site. -->
  <div class="voile" role="presentation" onclick={() => (vscode = null)}>
    <div class="dialogue carte vscode" role="dialog" aria-modal="true" tabindex="-1" onclick={(e) => e.stopPropagation()} onkeydown={(e) => e.key === "Escape" && (vscode = null)}>
      <h3>🐞 {t("xdebug.vscode_titre", { site: v.site })}</h3>
      {#if v.c.ecrit}
        <p class="ok">✓ {t("xdebug.vscode_ecrit")} <span class="mono">{v.c.fichier}</span></p>
      {:else}
        <p class="avert">{t("xdebug.vscode_existant", { fichier: v.c.fichier })}</p>
        <textarea class="mono" readonly rows="10">{v.c.contenu}</textarea>
        <button class="lien" onclick={() => navigator.clipboard.writeText(v.c.contenu)}>{t("creation.copier")}</button>
      {/if}
      <ol class="petit">
        <li>{t("xdebug.vscode_etape1")}</li>
        <li>{t("xdebug.vscode_etape2")}</li>
        <li>{t("xdebug.vscode_etape3")}</li>
        <li>{t("xdebug.vscode_etape4")}</li>
      </ol>
      <div class="dialogue-boutons">
        <button onclick={() => api.openPath(sites.find((x) => x.name === v.site)?.dir ?? "").catch((e) => (erreur = tErreur(e)))}>📁 {t("sites.ouvrir_dossier")}</button>
        <button class="primaire" onclick={() => (vscode = null)}>{t("sites.fermer")}</button>
      </div>
    </div>
  </div>
{/if}

{#if confirmation}
  {@const c = confirmation}
  <!-- Confirmation avant migration. -->
  <div class="voile" role="presentation" onclick={() => (confirmation = null)}>
    <div class="dialogue carte" role="dialog" aria-modal="true" tabindex="-1" onclick={(e) => e.stopPropagation()} onkeydown={(e) => e.key === "Escape" && (confirmation = null)}>
      <h3>{t("sites.migrer_titre", { site: c.site.name })}</h3>
      <p><strong>{libelleBase(c.site.db_actuel)}</strong> → <strong>{nomMoteur(c.cible.moteur)} {c.cible.branch}</strong> (port {c.cible.port})</p>
      <p>{estConversion(c.site, c.cible) ? t("sites.migrer_conversion") : t("sites.migrer_copie")}</p>
      <p class="muted petit">{t("sites.migrer_conserve")}</p>
      <div class="dialogue-boutons">
        <button onclick={() => (confirmation = null)}>{t("sites.annuler")}</button>
        <button class="primaire" onclick={migrer}>⇄ {t("sites.migrer")}</button>
      </div>
    </div>
  </div>
{/if}

{#if sites.length === 0}
  <p class="muted">{t("sites.aucun")}</p>
{:else}
  <table class="carte">
    <thead>
      <tr><th>{t("sites.col_site")}</th><th class="col-type"></th><th>PHP</th><th>{t("sites.col_base")}</th><th>{t("sites.col_ouvrir")}</th><th></th></tr>
    </thead>
    <tbody>
      {#each sites as s (s.name)}
        <tr>
          <td>
            <strong class="nom">{s.name}</strong>
            {#if partages[s.name]}<button class="partage" title={partages[s.name]} onclick={() => (partageDe = s)}>🌍 {t("partage.badge")}</button>{/if}
            <div class="muted petit mono" title={s.root}>{s.host}{s.root !== s.dir ? ` → ${s.root.replace(s.dir, "").replaceAll("\\", "/")}` : ""}</div>
          </td>
          <td class="col-type">{#if s.type_site}<LogoSite type={s.type_site} />{/if}</td>
          <td>
            <!-- Comme pour les bases : version actuelle (texte) → liste → bouton, actif si la cible diffère. -->
            <div class="base">
              <span class="actuelle" title={s.php_version ? `PHP ${s.php_version}` : ""}>{libellePhp(s.php_choice ?? "")}</span>
              <span class="cible">
                <span class="muted">→</span>
                <select bind:value={ciblesPhp[s.name]} disabled={occupe[s.name]}>
                  <option value="">{t("sites.php_defaut", { version: defaut?.branch ?? "—" })}</option>
                  {#each branches as b}<option value={b}>PHP {b}</option>{/each}
                  {#if s.php_choice && !branches.includes(s.php_choice)}
                    <option value={s.php_choice}>PHP {s.php_choice} ({t("sites.non_installe")})</option>
                  {/if}
                </select>
                <button disabled={occupe[s.name] || (ciblesPhp[s.name] ?? "") === (s.php_choice ?? "")} onclick={() => demanderChangementPhp(s)}>
                  {occupe[s.name] ? t("sites.php_en_cours") : t("sites.php_changer")}
                </button>
              </span>
            </div>
            {#if s.php_missing}<div class="avert petit">{t("sites.php_manquant", { branche: s.php_choice ?? "", version: s.php_version ?? "—" })}</div>{/if}
          </td>
          <td>
            <!-- Base actuelle (texte) → base cible (liste) → bouton, actif seulement si la cible diffère. -->
            <div class="base">
              <span class="actuelle" title={s.db_version ? `${nomMoteur(s.db_moteur)} ${s.db_version}` : ""}>
                {libelleBase(s.db_actuel)}{#if s.db_defaut}&nbsp;<span class="muted">({t("services.par_defaut")})</span>{/if}
              </span>
              {#if bases.length > 1}
                <span class="cible">
                <span class="muted">→</span>
                <select bind:value={cibles[s.name]} disabled={occupe["db-" + s.name]} title={t("sites.db_aide")}>
                  {#each bases as b (b.choix)}
                    <!-- WordPress ne fonctionne pas avec PostgreSQL. -->
                    <option value={b.choix} disabled={s.wordpress && b.moteur === "postgresql"}>
                      {nomMoteur(b.moteur)} {b.branch}{b.choix === baseDefaut?.choix ? ` (${t("services.par_defaut")})` : ""}
                    </option>
                  {/each}
                </select>
                <button disabled={occupe["db-" + s.name] || !cibles[s.name] || cibles[s.name] === s.db_actuel} onclick={() => demanderMigration(s)}>
                  ⇄ {occupe["db-" + s.name] ? t("sites.db_en_cours") : t("sites.migrer")}
                </button>
                </span>
              {/if}
            </div>
          </td>
          <td class="liens">
            <!-- Menu « Ouvrir » : adresses du site et dossier, regroupés pour garder une ligne compacte. -->
            <div class="menu">
              <button onclick={(e) => { e.stopPropagation(); menuOuvert = menuOuvert === s.name ? null : s.name; }}>{t("sites.ouvrir_menu")} ▾</button>
              {#if menuOuvert === s.name}
                <div class="menu-liste">
                  {#if declare(s)}
                    {#if httpsActif}<button onclick={() => ouvrir(urlSite(s, true))}>🔒 {urlSite(s, true)}</button>{/if}
                    <button onclick={() => ouvrir(urlSite(s, false))}>🌐 {urlSite(s, false)}</button>
                  {:else}
                    <span class="muted petit" title={t("sites.domaine_non_declare")}>{t("sites.domaine_a_declarer")}</span>
                  {/if}
                  <button onclick={() => ouvrir(s.local_url)}>🖥 {s.local_url}</button>
                  <hr />
                  <button onclick={() => { menuOuvert = null; api.openPath(s.dir).catch((e) => (erreur = tErreur(e))); }}>📁 {t("sites.ouvrir_dossier")}</button>
                  <button onclick={() => ouvrirConfig(s.name)}>⚙ {t("sites.config_menu")}</button>
                  <button onclick={() => { menuOuvert = null; sauvegardesDe = s.name; }}>💾 {t("sauvegardes.menu")}</button>
                  <button onclick={() => configurerVscode(s.name)}>🐞 {t("xdebug.vscode_menu")}</button>
                  <button onclick={() => { menuOuvert = null; partageDe = s; }}>🌍 {t("partage.menu")}</button>
                </div>
              {/if}
            </div>
          </td>
          <td class="actions">
            {#if s.wordpress}
              <button title={t("sites.wp_fix_aide")} disabled={occupe["wp-" + s.name]} onclick={() => executer("wp-" + s.name, async () => {
                const r = await api.siteWpFix(s.name);
                return r.ancienne ? t("sites.wp_fix_ok", { site: s.name, de: r.ancienne, vers: r.nouvelle }) : t("sites.wp_fix_rien", { site: s.name, url: r.nouvelle });
              })}>🔧 <span class="libelle">{occupe["wp-" + s.name] ? t("sites.wp_fix_en_cours") : t("sites.wp_fix")}</span></button>
            {/if}
            <button title={t("sites.terminal")} onclick={() => terminal(s)}>&gt;_ <span class="libelle">{t("sites.terminal")}</span></button>
          </td>
        </tr>
      {/each}
    </tbody>
  </table>
{/if}

<style>
  .barre { display: flex; gap: 12px; align-items: center; margin-bottom: 14px; }
  .bandeau { display: flex; justify-content: space-between; align-items: center; gap: 16px; padding: 12px 16px; margin-bottom: 12px; border-radius: 8px; border: 1px solid var(--accent); background: var(--bg-card); }
  .carte { background: var(--bg-card); border: 1px solid var(--border); border-radius: 8px; }
  .https { display: flex; justify-content: space-between; align-items: center; gap: 16px; padding: 12px 16px; margin-bottom: 12px; }
  /* Pas d'overflow: hidden (il couperait le menu « Ouvrir ») : coins arrondis via border-collapse: separate. */
  table.carte { width: 100%; border-collapse: separate; border-spacing: 0; }
  th { text-align: left; font-weight: 600; font-size: 12px; color: var(--muted); padding: 8px 10px; border-bottom: 1px solid var(--border); }
  td { padding: 8px 10px; border-top: 1px solid var(--border); vertical-align: middle; }
  select { font: inherit; padding: 4px 8px; border-radius: 6px; border: 1px solid var(--border); background: var(--bg); color: var(--fg); }
  .menu { position: relative; display: inline-block; }
  .menu > button { white-space: nowrap; }
  .menu-liste { position: absolute; right: 0; top: calc(100% + 4px); z-index: 10; min-width: 260px; display: flex; flex-direction: column; padding: 6px; background: var(--bg-card); border: 1px solid var(--border); border-radius: 8px; box-shadow: 0 6px 20px rgba(0, 0, 0, 0.18); }
  .menu-liste button { border: 0; background: none; text-align: left; padding: 6px 10px; border-radius: 6px; white-space: nowrap; }
  .menu-liste button:hover { background: var(--bg-hover); }
  .menu-liste hr { border: 0; border-top: 1px solid var(--border); margin: 4px 0; width: 100%; }
  .menu-liste span { padding: 6px 10px; }
  .actions { text-align: right; }
  .actions button { margin: 2px 0 2px 4px; white-space: nowrap; }
  .nom { white-space: nowrap; }
  .partage { margin-left: 6px; padding: 0 8px; font-size: 11px; border-radius: 10px; border: 1px solid var(--accent); background: transparent; color: var(--accent); cursor: pointer; }
  td .mono { white-space: nowrap; }
  /* Fenêtre étroite (taille par défaut) : boutons d'action en icônes seules, libellé en infobulle. */
  @media (max-width: 1300px) {
    .actions .libelle { display: none; }
  }
  .col-type { width: 22px; padding-left: 0; padding-right: 0; }
  /* Base actuelle, puis « → liste + Migrer » qui restent ensemble (retour à la ligne si la fenêtre est étroite). */
  .base { display: flex; align-items: center; column-gap: 8px; row-gap: 4px; flex-wrap: wrap; }
  .base .actuelle { white-space: nowrap; }
  .cible { display: inline-flex; align-items: center; gap: 6px; white-space: nowrap; }
  .rapport { padding: 12px 16px; margin-bottom: 12px; }
  .rapport-tete { display: flex; justify-content: space-between; align-items: center; }
  .rapport ul { margin: 4px 0 8px; padding-left: 20px; }
  .voile { position: fixed; inset: 0; z-index: 50; background: rgba(0, 0, 0, 0.35); display: grid; place-items: center; }
  .dialogue { max-width: 520px; padding: 18px 20px; box-shadow: 0 10px 30px rgba(0, 0, 0, 0.3); }
  .dialogue h3 { margin: 0 0 10px; }
  .dialogue.config { max-width: 820px; width: 90vw; }
  .dialogue.vscode { max-width: 640px; }
  .vscode textarea { width: 100%; box-sizing: border-box; font-size: 12px; background: var(--bg); color: var(--fg); border: 1px solid var(--border); border-radius: 6px; }
  .vscode ol { padding-left: 20px; }
  .vscode ol li { margin: 4px 0; }
  .config textarea { width: 100%; box-sizing: border-box; min-height: 320px; resize: vertical; font-size: 12.5px; padding: 8px 10px; border: 1px solid var(--border); border-radius: 6px; background: var(--bg); color: var(--fg); tab-size: 4; }
  .config pre.erreur { white-space: pre-wrap; max-height: 160px; overflow: auto; }
  .case { display: block; margin: 6px 0; }
  .verif { margin-top: 12px; padding-top: 10px; border-top: 1px solid var(--border); }
  .verif ul { margin: 4px 0; padding-left: 18px; }
  .dialogue-boutons { display: flex; justify-content: flex-end; gap: 8px; margin-top: 14px; }
  .petit { font-size: 12px; }
  .avert { color: var(--accent); }
  .ok { color: var(--ok); }
  .erreur { color: var(--danger); white-space: pre-wrap; font-family: inherit; }
  .info { color: var(--ok); }
</style>
