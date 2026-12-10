<!--
  Partage d'un site sur Internet (tunnel rapide Cloudflare) : avertissement, démarrage,
  adresse publique à copier ou ouvrir, arrêt. Le tunnel tourne côté Rust : fermer ce
  dialogue ne l'arrête pas (seul « Arrêter le partage » ou quitter Rustserv l'arrête).
-->
<script lang="ts">
  import { onMount } from "svelte";
  import { openUrl } from "@tauri-apps/plugin-opener";
  import { t, tErreur, locale } from "../i18n";
  import { api, type EtatPartage } from "../lib/api";

  let { site, wordpress, fermer, change }: { site: string; wordpress: boolean; fermer: () => void; change: () => void } = $props();

  let partage = $state<EtatPartage | null>(null);
  let enCours = $state(false);
  let erreur = $state<string | null>(null);
  let copie = $state(false);

  onMount(async () => {
    try {
      partage = (await api.sitePartages()).find((p) => p.site === site) ?? null;
    } catch (e) {
      erreur = tErreur(e);
    }
  });

  async function demarrer() {
    enCours = true;
    erreur = null;
    try {
      partage = await api.sitePartager(site);
      change();
    } catch (e) {
      erreur = tErreur(e);
    } finally {
      enCours = false;
    }
  }

  async function arreter() {
    await api.sitePartageArreter(site).catch((e) => (erreur = tErreur(e)));
    partage = null;
    change();
  }

  async function copier() {
    if (!partage) return;
    await navigator.clipboard.writeText(partage.url);
    copie = true;
    setTimeout(() => (copie = false), 2000);
  }

  const heure = (s: number) => new Date(s * 1000).toLocaleTimeString(locale(), { hour: "2-digit", minute: "2-digit" });
</script>

<div class="voile" role="presentation">
  <div class="dialogue" role="dialog" aria-modal="true">
    <h3>🌍 {t("partage.titre", { site })}</h3>

    {#if partage}
      <p>{t("partage.actif")}</p>
      <div class="adresse">
        <code>{partage.url}</code>
        <button onclick={copier}>{copie ? "✓ " + t("partage.copie") : t("partage.copier")}</button>
        <button onclick={() => partage && openUrl(partage.url)}>↗ {t("partage.ouvrir")}</button>
      </div>
      <p class="muted petit">{t("partage.depuis", { heure: heure(partage.depuis) })} · {t("partage.delai")}</p>
      <p class="avert petit">⚠ {t("partage.avertissement")}</p>
      {#if wordpress}<p class="muted petit">{t("partage.wordpress")}</p>{/if}
    {:else}
      <p>{t("partage.explication")}</p>
      <p class="avert">⚠ {t("partage.avertissement")}</p>
      {#if wordpress}<p class="muted petit">{t("partage.wordpress")}</p>{/if}
      {#if enCours}<p class="muted">⏳ {t("partage.en_cours")} <span class="petit">{t("partage.premiere_fois")}</span></p>{/if}
    {/if}

    {#if erreur}<pre class="erreur">{erreur}</pre>{/if}

    <div class="boutons">
      <button disabled={enCours} onclick={fermer}>{t("sites.fermer")}</button>
      {#if partage}
        <button class="danger" onclick={arreter}>■ {t("partage.arreter")}</button>
      {:else}
        <button class="primaire" disabled={enCours} onclick={demarrer}>{enCours ? t("partage.en_cours") : t("partage.demarrer")}</button>
      {/if}
    </div>
  </div>
</div>

<style>
  .voile { position: fixed; inset: 0; z-index: 50; background: rgba(0, 0, 0, 0.35); display: grid; place-items: center; }
  .dialogue { width: min(640px, 92vw); max-height: 86vh; overflow: auto; padding: 18px 20px; background: var(--bg-card); border: 1px solid var(--border); border-radius: 8px; box-shadow: 0 10px 30px rgba(0, 0, 0, 0.3); }
  h3 { margin: 0 0 10px; }
  .adresse { display: flex; gap: 8px; align-items: center; flex-wrap: wrap; margin: 6px 0; }
  .adresse code { font-size: 14px; padding: 6px 10px; border: 1px solid var(--accent); border-radius: 6px; user-select: all; }
  .petit { font-size: 12px; }
  .avert { color: #b45309; }
  pre.erreur { color: var(--danger); white-space: pre-wrap; max-height: 160px; overflow: auto; }
  .boutons { display: flex; justify-content: flex-end; gap: 8px; margin-top: 14px; }
</style>
