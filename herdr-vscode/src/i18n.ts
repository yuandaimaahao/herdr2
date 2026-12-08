export function isZhLocale(lang?: string): boolean {
  const raw = (lang ?? process.env.VSCODE_NLS_CONFIG ?? "").toLowerCase();
  return raw.startsWith("zh") || raw.includes('"locale":"zh');
}

let currentLang = "en";

export function setUiLanguage(lang: string): void {
  currentLang = lang || "en";
}

export function getUiLanguage(): "zh-CN" | "en" {
  return isZhLocale(currentLang) ? "zh-CN" : "en";
}

export function tr(en: string, zh: string): string {
  return isZhLocale(currentLang) ? zh : en;
}
