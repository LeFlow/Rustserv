// Mini système de traduction.
//
// - Les textes sont dans des fichiers JSON par langue (fr.json, en.json) ; le test Rust
//   `error::tests::langues_completes` vérifie qu'ils ont les mêmes clés et paramètres.
// - Les clés sont hiérarchiques : "erreurs.port.occupe".
// - Les paramètres s'écrivent {nom} dans le texte : "Le port {port} est utilisé".
//
// Le Rust renvoie des erreurs { code, params } : `tErreur()` les traduit.

import fr from "./fr.json";
import en from "./en.json";

type Dict = { [k: string]: string | Dict };
const langues: Record<string, Dict> = { fr, en };
let code = "fr";
let courante: Dict = langues.fr;

/** Langue de Windows (vue par WebView2) : français pour toute variante, sinon anglais. */
function langueSysteme(): string {
  return navigator.language.toLowerCase().startsWith("fr") ? "fr" : "en";
}

/** Applique la langue choisie dans les Paramètres (`null` = langue de Windows). */
export function choisirLangue(choix: string | null | undefined) {
  code = choix && choix in langues ? choix : langueSysteme();
  courante = langues[code];
  document.documentElement.lang = code;
}

/** Code de la langue courante (« fr », « en »). */
export const langue = () => code;

/** Locale pour les dates et nombres (toLocaleString). */
export const locale = () => (code === "fr" ? "fr-FR" : "en-GB");

function lookup(dict: Dict, cle: string): string | undefined {
  let node: string | Dict | undefined = dict;
  for (const part of cle.split(".")) {
    if (typeof node !== "object" || node === null) return undefined;
    node = node[part];
  }
  return typeof node === "string" ? node : undefined;
}

/** Traduit une clé ; renvoie la clé elle-même si elle est introuvable (facile à repérer). */
export function t(cle: string, params: Record<string, unknown> = {}): string {
  const texte = lookup(courante, cle) ?? lookup(langues.fr, cle) ?? cle;
  return texte.replace(/\{(\w+)\}/g, (_, nom) => String(params[nom] ?? `{${nom}}`));
}

/** Erreur telle qu'envoyée par le backend Rust. */
export interface ErreurBackend {
  code: string;
  params: Record<string, unknown>;
  detail: string;
}

/** Traduit une erreur renvoyée par `invoke()` (ou n'importe quelle exception). */
export function tErreur(e: unknown): string {
  if (e && typeof e === "object" && "code" in e) {
    const err = e as ErreurBackend;
    const cle = `erreurs.${err.code}`;
    const msg = t(cle, err.params);
    return msg === cle ? t("erreurs.inconnue", { detail: err.detail }) : msg;
  }
  return t("erreurs.inconnue", { detail: String(e) });
}
