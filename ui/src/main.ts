import { mount } from "svelte";
import App from "./App.svelte";
import { choisirLangue, t } from "./i18n";
import { api } from "./lib/api";
import "./styles.css";

const cible = document.getElementById("app")!;

// L'interface ne fonctionne que dans la fenêtre Rustserv (pas dans un navigateur
// ouvert sur http://localhost:5173) : le backend Rust n'y est pas accessible.
if ("__TAURI_INTERNALS__" in window) {
  // Langue choisie dans les Paramètres, appliquée avant le premier affichage.
  api
    .settingsGet()
    .then((r) => choisirLangue(r.settings.langue))
    .catch(() => choisirLangue(null))
    .finally(() => mount(App, { target: cible }));
} else {
  choisirLangue(null);
  cible.innerHTML = `<p style="padding:24px">${t("app.hors_tauri")}</p>`;
}
