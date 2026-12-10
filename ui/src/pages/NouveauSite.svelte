<!--
  Création d'un site en un clic : WordPress, Laravel, Symfony ou site vide.
  1. formulaire (nom, modèle, PHP, base, compte WordPress) ;
  2. suivi des étapes en direct (événements « creation-progress ») ;
  3. résultat : adresse, identifiants WordPress.
  En cas d'échec, Rustserv retire le dossier et la base créés.
-->
<script lang="ts">
  import { onDestroy, onMount } from "svelte";
  import { openUrl } from "@tauri-apps/plugin-opener";
  import { langue, t, tErreur } from "../i18n";
  import { api, nomMoteur, type BaseVersion, type EtapeCreation, type ModeleSite, type ResultatCreation } from "../lib/api";
  import LogoSite from "../components/LogoSite.svelte";

  let { fermer, termine }: { fermer: () => void; termine: () => void } = $props();

  const MODELES: ModeleSite[] = ["wordpress", "laravel", "symfony", "vide"];
  const ETAPES: EtapeCreation[] = ["outils", "base", "telechargement", "configuration", "installation"];

  // Formulaire
  let nom = $state("");
  let modele = $state<ModeleSite>("wordpress");
  let php = $state("");
  let base = $state("");
  let titre = $state("");
  let admin = $state("admin");
  let motDePasse = $state("");
  let email = $state("");

  // Données de référence
  let branches = $state<string[]>([]);
  let phpDefaut = $state<string | null>(null);
  let bases = $state<BaseVersion[]>([]);
  let tld = $state("test");

  // Déroulement
  let enCours = $state(false);
  let etape = $state<EtapeCreation | null>(null);
  let erreur = $state<string | null>(null);
  let resultat = $state<ResultatCreation | null>(null);
  let arreterEcoute: (() => void) | null = null;

  onMount(async () => {
    try {
      const [vue, b, r] = await Promise.all([api.phpOverview(), api.basesVersions(), api.settingsGet()]);
      branches = vue.versions.filter((v) => v.active).map((v) => v.branch);
      phpDefaut = vue.versions.find((v) => v.default)?.branch ?? null;
      bases = b;
      tld = r.settings.tld;
    } catch (e) {
      erreur = tErreur(e);
    }
    arreterEcoute = await api.onCreation((e) => (etape = e));
  });
  onDestroy(() => arreterEcoute?.());

  /** « Mon Site é » → « mon-site-e » : le nom devient directement un domaine valide. */
  function normaliser(v: string) {
    return v
      .normalize("NFD")
      .replace(/[̀-ͯ]/g, "")
      .toLowerCase()
      .replace(/[\s_.]+/g, "-")
      .replace(/[^a-z0-9-]/g, "")
      .replace(/-{2,}/g, "-")
      .replace(/^-+/, "");
  }

  /** WordPress : MariaDB / MySQL uniquement. */
  const basesPossibles = $derived(modele === "wordpress" ? bases.filter((b) => b.moteur !== "postgresql") : bases);
  /** Base sélectionnée encore valable (ex. PostgreSQL choisi puis passage à WordPress). */
  $effect(() => {
    if (base && !basesPossibles.some((b) => b.choix === base)) base = "";
  });
  const nomValide = $derived(/^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/.test(nom));
  const sansBase = $derived(modele !== "vide" && bases.length === 0);
  const libelleModele = (m: ModeleSite) => t(`creation.modele.${m}`);

  async function creer(ev: SubmitEvent) {
    ev.preventDefault();
    if (!nomValide || enCours) return;
    enCours = true;
    erreur = null;
    etape = null;
    try {
      resultat = await api.siteCreate(
        { nom, modele, titre: titre || undefined, admin: admin || undefined, mot_de_passe: motDePasse || undefined, email: email || undefined, langue: langue() },
        php || null,
        modele === "vide" ? null : base || null,
      );
      termine();
    } catch (e) {
      erreur = tErreur(e);
    } finally {
      enCours = false;
    }
  }

  const etatEtape = (e: EtapeCreation) => {
    if (!etape) return "attente";
    const i = ETAPES.indexOf(e), courant = ETAPES.indexOf(etape);
    return i < courant ? "fait" : i === courant ? "encours" : "attente";
  };
</script>

<section class="panneau">
  <header>
    <strong>＋ {t("creation.titre")}</strong>
    <button class="lien" disabled={enCours} onclick={fermer}>✕ {t("sites.fermer")}</button>
  </header>

  {#if resultat}
    <!-- Résultat -->
    {@const r = resultat}
    <p class="ok">✓ {t("creation.fini", { site: r.site })}</p>
    <dl>
      <dt>{t("creation.adresse")}</dt>
      <dd><button class="lien" onclick={() => openUrl(r.url)}>{r.url} ↗</button></dd>
      {#if r.admin_url}
        <dt>{t("creation.administration")}</dt>
        <dd><button class="lien" onclick={() => openUrl(r.admin_url!)}>{r.admin_url} ↗</button></dd>
        <dt>{t("creation.identifiant")}</dt>
        <dd class="mono">{r.admin}</dd>
        <dt>{t("creation.mot_de_passe")}</dt>
        <dd class="mono">{r.mot_de_passe} <button class="lien" onclick={() => navigator.clipboard.writeText(r.mot_de_passe ?? "")}>{t("creation.copier")}</button></dd>
      {/if}
      {#if r.base}
        <dt>{t("creation.base")}</dt>
        <dd class="mono">{r.base}</dd>
      {/if}
      <dt>{t("creation.dossier")}</dt>
      <dd class="mono">{r.dossier}</dd>
    </dl>
    <p class="muted petit">{t("creation.domaine_a_declarer", { domaine: `${r.site}.${tld}` })}</p>
    {#if r.mot_de_passe}<p class="avert petit">{t("creation.noter_mot_de_passe")}</p>{/if}
    <div class="boutons"><button class="primaire" onclick={fermer}>{t("creation.terminer")}</button></div>
  {:else}
    <form onsubmit={creer}>
      <!-- Modèle -->
      <div class="modeles">
        {#each MODELES as m (m)}
          <label class="modele" class:choisi={modele === m}>
            <input type="radio" bind:group={modele} value={m} disabled={enCours} />
            <LogoSite type={{ framework: m === "vide" ? "php" : m, version: null }} />
            <span>{libelleModele(m)}</span>
          </label>
        {/each}
      </div>
      <p class="muted petit">{t(`creation.aide.${modele}`)}</p>

      <div class="grille">
        <label>
          {t("creation.nom")}
          <input type="text" required maxlength="63" value={nom} disabled={enCours} placeholder="mon-site"
            oninput={(e) => { nom = normaliser(e.currentTarget.value); e.currentTarget.value = nom; }} />
          <span class="apercu mono">{nom ? `www/${nom} → ${nom}.${tld}` : " "}</span>
        </label>
        <label>
          PHP
          <select bind:value={php} disabled={enCours}>
            <option value="">{t("sites.php_defaut", { version: phpDefaut ?? "—" })}</option>
            {#each branches as b (b)}<option value={b}>PHP {b}</option>{/each}
          </select>
        </label>
        {#if modele !== "vide"}
          <label>
            {t("creation.base")}
            <select bind:value={base} disabled={enCours}>
              <option value="">{t("creation.base_defaut")}</option>
              {#each basesPossibles as b (b.choix)}<option value={b.choix}>{nomMoteur(b.moteur)} {b.branch}</option>{/each}
            </select>
          </label>
        {/if}
      </div>

      {#if modele === "wordpress"}
        <!-- Compte administrateur WordPress (tout est facultatif). -->
        <div class="grille">
          <label>{t("creation.wp_titre")}<input type="text" bind:value={titre} disabled={enCours} placeholder={nom || "mon-site"} /></label>
          <label>{t("creation.identifiant")}<input type="text" bind:value={admin} disabled={enCours} /></label>
          <label>{t("creation.mot_de_passe")}<input type="text" bind:value={motDePasse} disabled={enCours} placeholder={t("creation.mot_de_passe_genere")} /></label>
          <label>{t("creation.email")}<input type="email" bind:value={email} disabled={enCours} placeholder={`admin@${nom || "mon-site"}.${tld}`} /></label>
        </div>
      {/if}

      {#if sansBase}<p class="avert petit">{t("creation.aucune_base")}</p>{/if}

      {#if enCours && modele !== "vide"}
        <!-- Suivi en direct -->
        <ol class="etapes">
          {#each ETAPES as e (e)}
            {@const s = etatEtape(e)}
            <li class={s}>{s === "fait" ? "✓" : s === "encours" ? "⏳" : "○"} {t(`creation.etape.${e}${e === "telechargement" ? "_" + modele : ""}`)}</li>
          {/each}
        </ol>
        {#if modele === "laravel" || modele === "symfony"}<p class="muted petit">{t("creation.patience")}</p>{/if}
      {/if}

      {#if erreur}<pre class="erreur">{erreur}</pre>{/if}

      <div class="boutons">
        <button type="button" disabled={enCours} onclick={fermer}>{t("sites.annuler")}</button>
        <button class="primaire" type="submit" disabled={enCours || !nomValide || sansBase}>
          {enCours ? t("creation.en_cours") : t("creation.creer", { modele: libelleModele(modele) })}
        </button>
      </div>
    </form>
  {/if}
</section>

<style>
  .panneau { background: var(--bg-card); border: 1px solid var(--accent); border-radius: 8px; padding: 14px 18px; margin-bottom: 16px; }
  header { display: flex; justify-content: space-between; align-items: center; margin-bottom: 10px; }
  .modeles { display: flex; gap: 8px; flex-wrap: wrap; }
  .modele { display: flex; align-items: center; gap: 8px; padding: 8px 14px; border: 1px solid var(--border); border-radius: 8px; cursor: pointer; }
  .modele.choisi { border-color: var(--accent); box-shadow: 0 0 0 1px var(--accent); }
  .modele input { margin: 0; }
  .grille { display: grid; grid-template-columns: repeat(auto-fill, minmax(220px, 1fr)); gap: 10px 14px; margin-top: 12px; }
  .grille label { display: flex; flex-direction: column; gap: 4px; }
  input[type="text"], input[type="email"], select { font: inherit; padding: 5px 8px; border: 1px solid var(--border); border-radius: 6px; background: var(--bg); color: var(--fg); }
  .apercu { color: var(--accent); min-height: 1em; }
  .petit { font-size: 12px; margin: 6px 0 0; }
  .avert { color: #b45309; }
  .etapes { list-style: none; padding: 0; margin: 12px 0 0; display: flex; flex-wrap: wrap; gap: 6px 18px; }
  .etapes .attente { color: var(--muted); }
  .etapes .encours { font-weight: 600; }
  .boutons { display: flex; justify-content: flex-end; gap: 8px; margin-top: 14px; }
  .ok { color: var(--ok); font-weight: 600; }
  dl { display: grid; grid-template-columns: max-content 1fr; gap: 4px 14px; margin: 8px 0; }
  dt { color: var(--muted); }
  dd { margin: 0; }
  pre.erreur { color: var(--danger); white-space: pre-wrap; max-height: 200px; overflow: auto; margin: 12px 0 0; }
</style>
