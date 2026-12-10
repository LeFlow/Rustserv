<!--
  Sauvegardes de la base d'un site : liste, sauvegarde immédiate, restauration (après
  confirmation ; l'état actuel est d'abord sauvegardé automatiquement), suppression.
  Fichiers SQL dans sauvegardes/<site>/.
-->
<script lang="ts">
  import { onMount } from "svelte";
  import { t, tErreur } from "../i18n";
  import { api, nomMoteur, type Sauvegarde, type SauvegardesSite } from "../lib/api";

  let { site, fermer }: { site: string; fermer: () => void } = $props();

  let vue = $state<SauvegardesSite | null>(null);
  let enCours = $state<string | null>(null);
  let erreur = $state<string | null>(null);
  let info = $state<string | null>(null);
  /** Sauvegarde dont la restauration attend une confirmation. */
  let aRestaurer = $state<Sauvegarde | null>(null);

  async function charger() {
    try {
      vue = await api.siteBackups(site);
    } catch (e) {
      erreur = tErreur(e);
    }
  }
  onMount(charger);

  async function action(nom: string, f: () => Promise<string | null>) {
    enCours = nom;
    erreur = info = null;
    try {
      info = await f();
      await charger();
    } catch (e) {
      erreur = tErreur(e);
    } finally {
      enCours = null;
    }
  }

  const sauvegarder = () =>
    action("sauvegarde", async () => {
      const s = await api.siteBackup(site);
      return t("sauvegardes.faite", { taille: taille(s.taille) });
    });

  const restaurer = (s: Sauvegarde) => {
    aRestaurer = null;
    return action("restauration", async () => {
      const avant = await api.siteRestore(site, s.fichier);
      return t(avant ? "sauvegardes.restauree_avec_copie" : "sauvegardes.restauree", { date: date(s.date) });
    });
  };

  const supprimer = (s: Sauvegarde) =>
    action("suppression-" + s.fichier, async () => {
      await api.siteBackupDelete(site, s.fichier);
      return null;
    });

  const date = (secondes: number) => new Date(secondes * 1000).toLocaleString("fr-FR", { dateStyle: "medium", timeStyle: "short" });
  function taille(octets: number) {
    if (octets < 1024) return `${octets} o`;
    if (octets < 1024 * 1024) return `${(octets / 1024).toFixed(0)} Ko`;
    return `${(octets / 1024 / 1024).toFixed(1).replace(".", ",")} Mo`;
  }
  const fermerSiLibre = () => !enCours && (aRestaurer ? (aRestaurer = null) : fermer());
</script>

<div class="voile" role="presentation" onclick={fermerSiLibre}>
  <div class="dialogue" role="dialog" aria-modal="true" tabindex="-1" onclick={(e) => e.stopPropagation()} onkeydown={(e) => e.key === "Escape" && fermerSiLibre()}>
    <h3>{t("sauvegardes.titre", { site })}</h3>

    {#if vue}
      {#if vue.base}
        <p class="muted petit">{t("sauvegardes.aide", { base: vue.base, instance: vue.instance ?? "—" })}</p>
      {:else}
        <p class="avert">{t("erreurs.sauvegarde.aucune_base", { site })}</p>
      {/if}

      <div class="barre">
        <button class="primaire" disabled={!!enCours || !vue.base} onclick={sauvegarder}>
          {enCours === "sauvegarde" ? t("sauvegardes.en_cours") : "💾 " + t("sauvegardes.sauvegarder")}
        </button>
        <button disabled={!vue.sauvegardes.length} onclick={() => vue && api.openPath(vue.dossier).catch((e) => (erreur = tErreur(e)))}>📁 {t("sauvegardes.ouvrir_dossier")}</button>
      </div>

      {#if info}<p class="ok">✓ {info}</p>{/if}
      {#if erreur}<pre class="erreur">{erreur}</pre>{/if}
      {#if enCours === "restauration"}<p class="muted">⏳ {t("sauvegardes.restauration_en_cours")}</p>{/if}

      {#if aRestaurer}
        {@const s = aRestaurer}
        <!-- Confirmation : la base actuelle va être remplacée. -->
        <div class="confirmation">
          <p>{t("sauvegardes.confirmer", { date: date(s.date), base: vue.base ?? s.base })}</p>
          <p class="muted petit">{t("sauvegardes.confirmer_aide")}</p>
          <div class="boutons">
            <button onclick={() => (aRestaurer = null)}>{t("sites.annuler")}</button>
            <button class="primaire" onclick={() => restaurer(s)}>{t("sauvegardes.restaurer")}</button>
          </div>
        </div>
      {/if}

      {#if vue.sauvegardes.length}
        <table>
          <thead>
            <tr><th>{t("sauvegardes.date")}</th><th>{t("sauvegardes.origine")}</th><th>{t("sauvegardes.base")}</th><th>{t("sauvegardes.taille")}</th><th></th></tr>
          </thead>
          <tbody>
            {#each vue.sauvegardes as s (s.fichier)}
              <tr>
                <td title={s.fichier}>{date(s.date)}{#if s.genre === "auto"} <span class="badge">{t("sauvegardes.auto")}</span>{/if}</td>
                <td>{nomMoteur(s.moteur)} {s.branche}</td>
                <td class="mono">{s.base}</td>
                <td>{taille(s.taille)}</td>
                <td class="actions">
                  <button disabled={!!enCours || !vue.base} onclick={() => (aRestaurer = s)}>↺ {t("sauvegardes.restaurer")}</button>
                  <button class="danger" disabled={!!enCours} title={t("sauvegardes.supprimer")} onclick={() => supprimer(s)}>🗑</button>
                </td>
              </tr>
            {/each}
          </tbody>
        </table>
        <p class="muted petit">{t("sauvegardes.auto_aide", { max: 10 })}</p>
      {:else}
        <p class="muted">{t("sauvegardes.aucune")}</p>
      {/if}
    {:else if erreur}
      <pre class="erreur">{erreur}</pre>
    {/if}

    <div class="boutons">
      <button disabled={!!enCours} onclick={fermer}>{t("sites.fermer")}</button>
    </div>
  </div>
</div>

<style>
  .voile { position: fixed; inset: 0; z-index: 50; background: rgba(0, 0, 0, 0.35); display: grid; place-items: center; }
  .dialogue { width: min(760px, 92vw); max-height: 86vh; overflow: auto; padding: 18px 20px; background: var(--bg-card); border: 1px solid var(--border); border-radius: 8px; box-shadow: 0 10px 30px rgba(0, 0, 0, 0.3); }
  h3 { margin: 0 0 8px; }
  .barre { display: flex; gap: 8px; margin: 10px 0; }
  .petit { font-size: 12px; }
  .avert { color: #b45309; }
  .ok { color: var(--ok); }
  pre.erreur { color: var(--danger); white-space: pre-wrap; max-height: 160px; overflow: auto; }
  table { width: 100%; border-collapse: collapse; margin-top: 6px; }
  th, td { text-align: left; padding: 6px 8px; border-bottom: 1px solid var(--border); }
  th { font-weight: 600; color: var(--muted); font-size: 12px; }
  td.actions { text-align: right; white-space: nowrap; }
  td.actions button { margin-left: 4px; }
  .badge { font-size: 11px; padding: 1px 6px; border-radius: 10px; background: var(--bg-hover); color: var(--muted); }
  .confirmation { border: 1px solid var(--accent); border-radius: 8px; padding: 10px 14px; margin: 10px 0; }
  .confirmation p { margin: 0 0 6px; }
  .boutons { display: flex; justify-content: flex-end; gap: 8px; margin-top: 12px; }
</style>
