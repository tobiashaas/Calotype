// Every text of the window in one place (German first; English joins like the plugin's
// TranslatedStrings).
export const t = {
  sections: { shoots: "Shoots", profiles: "Profile", looks: "Looks", settings: "Einstellungen" },
  engine: { local: "Lokal", remote: "Server" },
  status: {
    connected: "Bridge läuft",
    offline: "Bridge nicht erreichbar",
    preparing: (n: number) => `${n} Fotos in Vorbereitung`,
  },
  profiles: {
    title: "Profile",
    lead: "Ein Profil lernt deinen Look aus fertigen Shoots und wendet ihn auf neue an.",
    empty: "Noch kein Profil. Trainiere eins in Lightroom über Datei > Zusatzmoduloptionen > Calotype.",
    state: { draft: "Entwurf", training: "Lernt …", ready: "Bereit", failed: "Fehlgeschlagen" },
    version: (v: number) => `Version ${v}`,
    marker: { none: "Ohne Freigabe-Markierung", label: (v: string) => `Freigabe: Farbe ${v}`, rating: (n: number) => `Freigabe: ab ${n} ★` },
    rename: "Umbenennen",
    save: "Speichern",
    cancel: "Abbrechen",
    delete: "Löschen",
    confirmDelete: (name: string) =>
      `„${name}“ löschen? Es verschwindet aus der Liste; bearbeitete Fotos behalten ihre Einstellungen.`,
  },
  shoots: {
    title: "Shoots",
    lead: "Hier erscheinen die Ordner deines offenen Lightroom-Katalogs als Shoots.",
    soon: "Kommt mit dem Befehlskanal zum Plugin (Phase 2, nächster Schritt).",
  },
  looks: {
    title: "Looks",
    lead: "Deine Lightroom-Vorgaben als Look für ein Profil oder einen Shoot.",
    soon: "Kommt mit dem Befehlskanal zum Plugin.",
  },
  settings: {
    title: "Einstellungen",
    engine: "Rechnet auf",
    engineLocal: "diesem Rechner (ohne Server)",
    engineRemote: (url: string) => `dem Server ${url}`,
    reachable: "erreichbar",
    unreachable: "nicht erreichbar — Aufträge warten",
    data: "Datenordner",
    version: "Version",
    photos: "Fotos",
    jobs: "Aufträge",
    nothing: "nichts",
  },
  queue: {
    pending: "wartet",
    uploaded: "vorbereitet",
    waiting_for_photos: "wartet auf Fotos",
    queued: "in der Warteschlange",
    running: "läuft",
    completed: "fertig",
    failed: "fehlgeschlagen",
  } as Record<string, string>,
  error: "Fehler",
};
