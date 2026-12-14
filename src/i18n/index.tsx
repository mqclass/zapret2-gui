import React, { createContext, useContext, useRef, useState } from "react";
import type { Language, Translations } from "./types";

interface I18nContextValue {
  language: Language;
  setLanguage: (lang: Language) => void;
  t: Translations;
}

const dictionaries = {
  ru: async () => (await import('./ru')).ru,
  en: async () => (await import('./en')).en,
  uk: async () => (await import('./uk')).uk,
};

const I18nContext = createContext<I18nContextValue | null>(null);
const STORAGE_KEY = "zapret2_language";

async function loadLanguage(language: Language) {
  return { language, t: await dictionaries[language]() };
}

export async function initialLanguage() {
  let saved: string | null = null;
  try { saved = localStorage.getItem(STORAGE_KEY); } catch {}
  if (saved === 'en' || saved === 'uk') {
    try { return await loadLanguage(saved); }
    catch (error) { console.error('Failed to load saved language:', error); }
  }
  return loadLanguage('ru');
}

interface ProviderProps {
  children: React.ReactNode;
  initial: Pick<I18nContextValue, 'language' | 't'>;
  preview?: (language: Language, t: Translations) => Translations;
}

export function I18nProvider({ children, initial, preview }: ProviderProps) {
  const [locale, setLocale] = useState(initial);
  const revision = useRef(0);
  const { language } = locale;

  const setLanguage = async (lang: Language) => {
    // Even selecting the current language cancels an in-flight switch.
    const request = ++revision.current;
    if (lang === language) return;
    try {
      const next = await loadLanguage(lang);
      if (request !== revision.current) return;
      setLocale(next);
    } catch (error) {
      console.error('Failed to switch language:', error);
      return;
    }
    try {
      localStorage.setItem(STORAGE_KEY, lang);
    } catch {}
  };

  const t = React.useMemo(() => preview ? preview(language, locale.t) : locale.t, [preview, locale, language]);

  return (
    <I18nContext.Provider value={{ language, setLanguage, t }}>
      {children}
    </I18nContext.Provider>
  );
}

export function useI18n() {
  const context = useContext(I18nContext);
  if (!context) throw new Error('Missing I18nProvider');
  return context;
}
