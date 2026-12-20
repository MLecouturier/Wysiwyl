# Wysiwyl

*What You See Is What You Listen*

*[English version](README.md)*

Wysiwyl est une application desktop Tauri qui transforme une image en musique : chargez une image, convertissez-la en grille de pixels, puis laissez un ou plusieurs synthétiseurs lire cette grille pour produire des notes MIDI en temps réel — la couleur devient la hauteur, la luminosité devient le rythme.

## Fonctionnalités

### Image
- Chargement via une boîte de dialogue native ; aperçu avec bascule original/traité.
- Grille de pixels : nombre de colonnes (slider logarithmique, hauteur déduite du ratio d'aspect) ; réduire la grille rogne les zones. Chaque cellule conserve sa teinte dominante et sa luminance moyenne : le texte fin reste lisible et les détails saturés gardent leur hauteur au lieu d'être délavés.
- Réglages : luminosité, contraste, vibrance, postérisation, texture, clarté, simplification et auto-niveaux, plus le tramage Floyd–Steinberg. Quand il est actif, les curseurs Simplification et Postérisation pilotent sa diffusion et ses niveaux, et le basculement du toggle inverse les deux curseurs pour garder une logique cohérente entre les modes. Double-cliquez sur un curseur pour le réinitialiser.
- Rotation (par pas de 90°), recadrage (libre ou 1:1 / 4:3 / 3:2 / 16:9), rotation fine et perspective ; zoom/pan de l'aperçu à la molette et au glisser.
- Pendant qu'un synthé joue, les contrôles structurels (chargement, rotation, recadrage, transformation, grille) se verrouillent ; les réglages de valeurs restent modifiables et s'appliquent au pas suivant.
- **Fenêtre de projection** (second écran, plein écran) : superpose l'original et la grille traitée. Un effet de masquage perce la couche du dessus — *Drag* (une traînée s'estompant derrière chaque tête de lecture) ou *Frontline* (la ligne perpendiculaire) — avec longueur, fondu et teinte réglables. La bascule « Voir l'original » échange les deux couches. Les zones sont masquées par défaut et se cyclent avec un bouton (tous les synthés / visibles seulement / aucun).

### LFO
- Trois LFO (cyan, magenta, jaune sombre) à 5 formes d'onde (sinus, triangle, dent de scie, carré, échantillon & maintien) et une fréquence réglée en glissant sur le graphe (en Hz ou en temps de métronome ; double-clic pour réinitialiser).
- Chaque LFO peut piloter n'importe quel réglage ajustable — les sept curseurs d'image, plus le décalage de teinte et le volume de canal de chaque synthé — avec sa propre amplitude et sa phase (100 % = opposition de phase). L'amplitude et la phase se règlent avant même d'assigner un LFO et sont conservées lorsqu'on le retire. Un LFO peut piloter plusieurs réglages. Une pastille à côté d'un curseur l'assigne ; un pouce fantôme et la valeur suivent la modulation.
- Cacher ou réduire la fenêtre quand rien ne joue arrête la modulation (rien à voir, rien à entendre) ; elle reprend sur sa phase au retour de la fenêtre. Pendant la lecture, la modulation continue toujours, fenêtre visible ou non : l'image traitée et la teinte/le volume modulés *sont* le son, donc un état de fenêtre ne peut jamais altérer une interprétation. Le moteur cadence la modulation quand la fenêtre est cachée (l'horloge d'animation de la vue web peut y être suspendue) ; si le système gèle complètement la page, plus rien ne s'exécute et la modulation reprend au retour.

### Synthétiseurs
Créez autant de synthétiseurs indépendants que vous le souhaitez, chacun lisant la grille de façon autonome et envoyant du MIDI en temps réel, cadencés par un métronome commun.

- **Modes** — Monophonique (teinte → une note, avec un curseur de décalage de teinte 0–360° ; un pixel sans teinte du tout — gris, noir, blanc — joue le milieu de la plage, donc une image en niveaux de gris ne reste pas bloquée sur sa note la plus grave) ou Polyphonique (R/V/B lus indépendamment → un accord de 1 à 3 notes ; les canaux se désactivent, leur survol affiche leur carte d'intensité).
- **Zones** — sélectionnez les pixels joués par rectangle, lasso ou baguette magique (adjacente/non adjacente, tolérance réglable). Stockées en composantes connexes exactes ; un clic/glisser depuis un pixel libre ajoute, depuis un pixel sélectionné retire ; éditables pendant la lecture. Survolez un pixel pour prévisualiser sa note. La sélection travaille sur toute la grille d'un coup : un lasso ou une baguette reste fluide et s'applique instantanément même sur une grande image, et ce qui est tracé hors de l'image est découpé à ses bords.
- **Surlignage** — le titre **Zones** du synthé déplié fait défiler une image de ce qu'il lira sur toute la grille : Off → Note → Rythme. *Note* : chaque pixel prend la teinte que le synthé y lit — le centre de la plage de teintes qui joue la note qu'il jouera, si bien que l'image montre quelle région de teintes est lue comme quelle note (avec seule la tessiture Grave, tout le cercle des teintes se déploie sur A0–B2, comme la règle sous le décalage de teinte). Deux pixels qui jouent la même note partagent une couleur ; en secteurs, la classe de hauteur partage la teinte de son secteur et l'octave fait varier la saturation, les pixels réduits au silence restant gris sombre. *Rythme* : un niveau de gris de la durée que chaque pixel jouera, sur une échelle absolue (double croche = noir, croche = gris foncé, noire = gris moyen, blanche = gris clair, ronde = blanc) ; le cycle le saute tant qu'une seule durée est active (une teinte plate) ou que le motif de lecture pilote la lecture (ses silences décident du déroulé), et le ramène à l'arrêt si l'un des deux change entre-temps. Il suit en direct les paramètres, l'image et les LFO, ne bloque jamais les outils de sélection, et n'est ni enregistré avec la session ni envoyé à la fenêtre de projection.
- **Silences** — Shift bascule un silence manuel sur les pixels sélectionnés (toujours parcourus, muets), Alt+Shift le retire.
- **Lecture** — sens (gauche→droite, droite→gauche, haut→bas, bas→haut, deux spirales) ; un bouton « tri » fusionne les zones en un balayage unique par position absolue.
- **Transport** — lecture/arrêt, rembobinage, pas en avant ; boucle, aller-retour ou lecture unique ; ratio de tempo par synthé (1/2 … 2 du métronome) et décalage des notes (0–50 % de son propre pas, Note On et Note Off retardés ensemble).
- **Quantification du lancement** — un réglage global **Off / Temps / Mesure** (à côté du kill switch) : un synthé démarré attend le prochain temps ou la prochaine mesure du métronome avant sa première note, son bouton lecture clignotant au rythme du temps tant qu'il est *armé* ; **Off** démarre immédiatement. Sauvegardé avec la session. Un second clic sur un synthé armé l'annule ; stop, le kill switch et la fin d'une lecture unique agissent toujours immédiatement. Un synthé sans zone ne s'arme jamais : le démarrer ne fait rien (et ne lance pas le métronome) tant qu'aucune zone n'est dessinée.
- **Longueurs de note** — double croche, croche, noire, blanche, ronde : la luminosité du pixel choisit sa durée ; inversion, ternaire (triolets), articulation soutenue/pizzicato et legato disponibles. La sélection du mode normal et la longueur de pas du motif de lecture sont deux états indépendants : changer de mode n'écrase jamais l'autre, et la sélection normale revient telle quelle à la désactivation du motif.
- **Timing** — quantize sur la mesure maître (le rythme des pas est recalé pour que la mesure contienne un nombre entier de pas, d'après la signature rythmique ; les longueurs de notes ne sont jamais coupées) et chance (probabilité de jeu par pas).
- **Motif de lecture** — filtre par synthé : seuls les pas cochés de son propre tempo jouent un pixel. Le motif est fait de sections de N pas (N = numérateur de la signature, 16 pas au total au maximum) ; pas cochés et silences font avancer le motif, un silence laissant la tête de lecture sur le même pixel, donc aucun pixel n'est sauté. On peut ajouter une section (copie de la précédente) ou retirer la dernière ; au moins un pas reste toujours coché. Compté en pas du synthé, pas en temps du métronome. Chaque pas — silences compris — dure la longueur de pas du motif (la plus courte des longueurs activées tant qu'aucune n'a été choisie pour lui) : la luminosité des pixels ne choisit donc plus de durée, et le legato comme l'inversion luminosité → longueur sont désactivés tant que le motif pilote la lecture (leurs valeurs sont conservées et reviennent à sa désactivation).
- **Accent** — niveaux de vélocité par pas (off / faible / normal / fort), cyclés sur les temps de la mesure, multipliés par des valeurs globales du fichier de config.
- **Plage de notes** — filtres basses (21–47), médiums (48–71), aigus (72–108) cumulables (bornes configurables), un par voix en polyphonique ; la note est recalée dans la plage autorisée, dont les bornes — et la note de début de chaque octave qu'elle contient — sont repérées sous le curseur de décalage de teinte en mode linéaire.
- **Gamme** — accroche les notes à une gamme définie dans le fichier de config (les 14 gammes intégrées servent de valeurs par défaut), avec une tonique choisissable (une gamme de douze demi-tons = aucune quantification).
- **Mapping par secteurs** — le mapping monophonique teinte → note reste linéaire (Off) ou découpe le cercle des teintes en secteurs égaux, un par degré de la gamme en partant de la tonique ; dans un secteur, la teinte parcourt les octaves de ce degré du grave vers l'aigu ou de l'aigu vers le grave. Une règle de secteurs sous le curseur de décalage de teinte affiche les frontières et les notes. Un degré absent de la tessiture retombe sur le mapping linéaire pour cette teinte.
- **Vélocité** — fenêtre min–max, en mode relatif (recalage, jamais sous 8 pour qu'un pixel désaturé reste audible) ou clamp ; l'alpha du pixel l'atténue, et un pixel totalement transparent est un silence.
- **MIDI** — port, canal (1–16, premier libre par défaut), volume de canal (CC 7) avec mute, et choix de banque/programme.
- **Organisation** — couleur d'identification, bascule de surlignage des zones, panneau d'infos (pixel, note, plages), renommage (double-clic), réordonnancement au glisser, copie des paramètres/zones d'un autre synthé, suppression sécurisée (double clic), enregistrement comme gabarit par défaut.
- **Aide contextuelle** — un bouton dans le pied de page active les explications au survol de n'importe quel contrôle.
- **Liste** — tout jouer / tout arrêter et un bouton panic (coupe toutes les notes) ; le métronome démarre et s'arrête de lui-même.
- **Scènes** — des combinaisons ordonnées de synthés sous la pile : ajouter une scène, choisir les synthés qu'elle contient, la lancer (les synthés sélectionnés démarrent, les autres terminent le temps ou la mesure en cours puis s'arrêtent, selon la quantification du lancement), réordonner au glisser, supprimer. Une scène lancée reste surlignée jusqu'à l'arrêt de son dernier synthé non partagé ; une scène plus récente reprend les synthés communs. Un lancement armé utilise un surlignage ambre distinct. Son bouton devient l'arrêt/annulation quantifié. Le panneau peut être réduit depuis la flèche à gauche de son titre. Une seule scène vide est conservée. Les scènes sont enregistrées avec la session.

### Sortie MIDI
- Le premier port disponible est connecté au démarrage ; chaque synthé peut viser son propre port (ouvert paresseusement).
- Messages Note On/Off en temps réel avec extinction propre ; le moteur bat à 12 wakes par temps, donc les longueurs de note restent précises.

### Utiliser Wysiwyl avec un DAW
- **Port virtuel** « Wysiwyl » (sortie) : apparaît comme une entrée MIDI dans le DAW pour piloter un instrument logiciel. Windows n'a pas de ports virtuels — utilisez loopMIDI.
- **Synchro de tempo** : l'application expose aussi un port d'entrée virtuel ; dirigez-y le MIDI clock du DAW et le métronome suit le tempo du projet (bordure bleue autour du champ tempo, contrôles désactivés, alignement sur les doubles croches). Ableton Live sur macOS ignore les ports virtuels : utilisez le bus IAC.
- **Quantification du lancement en synchro** : le compteur de temps suit l'horloge entrante, donc l'origine de la mesure est le moment où l'application a accroché l'horloge — il n'y a pas de Song Position Pointer, et la mesure n'est donc pas alignée sur la position absolue du DAW. Un synthé armé pour la « prochaine mesure » démarre au premier temps fort suivant l'accrochage.
- **Source d'horloge** (fichier de configuration, clé `clock_mode`) : *Interne* (tempo propre uniquement), *Auto* (défaut, suit toute horloge entrante), *Input* (seulement l'entrée nommée par `clock_source`) ou *Master* (diffuse sa propre horloge 24 ppqn sur toutes les sorties pendant la lecture). Ce réglage n'a pas de contrôle dans l'interface : il s'édite dans le fichier (rechargé à chaud). En mode *Input*, `clock_source` doit être le nom exact d'un port d'entrée — un nom absent ou obsolète revient à ne suivre aucune horloge.
- Le transport reste toujours dans Wysiwyl ; l'horloge ne porte que le tempo (et, en mode maître, l'état de lecture).

### Sessions de travail
- Un seul bouton **Parcourir**, sous le viewer, ouvre indifféremment une image ou une session : une image démarre un nouveau document sans titre (l'image, les réglages, les LFO et les synthés précédents sont abandonnés) ; une session `.wysiwyl` restaure toute la session.
- Sauvegarde/chargement d'un fichier `.wysiwyl` autoportant : image originale (base64 PNG), réglages, LFO et associations, métronome, scènes, et chaque synthé avec sa configuration complète (motifs de lecture compris).
- Le bouton d'enregistrement de la session est placé à côté de **Parcourir**. Il n'est actif que si le document contient une image, au moins un synthé et des modifications non enregistrées. Dans ce cas, une confirmation propose de sauvegarder avant d'ouvrir un autre fichier ; l'ouverture est verrouillée pendant la lecture. Un document modifié sans image ou sans synthé n'a rien à sauvegarder : il est abandonné sans confirmation (à l'ouverture comme à la fermeture). Tant que la nouvelle session n'est pas enregistrée, la barre de titre affiche le nom de l'image d'origine.
- Format version 3 (zones en RLE) ; les fichiers plus anciens sont refusés avec un message clair. L'état de lecture n'est pas restauré. Fermer une session sauvegardable avec des modifications non enregistrées propose de sauvegarder.
- Récupération après plantage : si la vue web est tuée (pression mémoire, page qui ne répond plus) la fenêtre se recharge d'elle-même, et la page restaurée se raccroche au moteur qui a continué de tourner — image, réglages, LFO, scènes, synthés, zones, fichier de session courant et état non enregistré reviennent, lecture comprise. Un bref message le signale ; une fenêtre de projection laissée orpheline par le rechargement est fermée (rouvrez-la depuis son bouton). L'instantané ne vit qu'en mémoire : un lancement normal ne restaure jamais rien.

### Configuration globale
Un fichier JSONC — du JSON avec commentaires `//` et `/* */` (ouvert via le bouton engrenage) — regroupe les options globales, appliquées au démarrage ; une fois ouvert il est surveillé et se recharge à chaud. Le fichier est généré avec un commentaire en anglais pour chaque clé, et ces commentaires sont conservés quand l'application le sauvegarde. Clés :

- `max_image_size` — plus grand côté des images importées (0 = plafonné à 8192).
- `default_bpm` — tempo de démarrage.
- `clock_mode` / `clock_source` — source d'horloge et son port d'entrée.
- `time_signature` — cadre du cycle d'accent (« 4/4 », « 7/8 »… ou tout « n/d » : n 1–16, d 1/2/4/8/16).
- `accent_levels` — multiplicateurs de vélocité des quatre niveaux d'accent.
- `note_range_bounds` — bornes basses/hautes des filtres basses/médiums/aigus.
- `synth_colors` — palette du sélecteur de couleur des synthés.
- `scales` — gammes proposées dans les sélecteurs de gamme, dans l'ordre du menu. Chaque entrée contient `name` (texte libre, unique, affiché tel quel — non traduit), `notes` (demi-tons depuis la tonique choisie, `0` = tonique, valeurs `0–11`, triées/dédoublonnées au chargement) et `enabled` (présence dans les menus). Les valeurs par défaut reprennent les 14 gammes intégrées ; une gamme désactivée utilisée par un synthé ou une session reste disponible pour lui via une option fantôme, et une session conserve sa propre copie des notes.

  ```json
  "scales": [
    { "name": "Majeure",  "notes": [0, 2, 4, 5, 7, 9, 11], "enabled": true },
    { "name": "Ma gamme", "notes": [0, 1, 4, 5, 7, 8, 11], "enabled": true },
    { "name": "Masquée",  "notes": [0, 3, 6, 9],           "enabled": false }
  ]
  ```
- `default_synth` — gabarit appliqué aux nouveaux synthés.
- `wheel_trackpad_threshold` — sensibilité de défilement des champs de valeur.
- `pizzicato_gate_ms` — durée minimale de note en mode pizzicato.
- `cursor_lead_ms` — avance du curseur de lecture, de l'affichage du temps du métronome et du pas de motif de lecture des synthés sur le son, en ms (0 = désactivé).
- `undo_depth` — profondeur de l'historique d'annulation des zones/silences.
- `quickstart_dismissed_version` — version de l'application pour laquelle le guide de démarrage a été masqué au lancement ; vide (valeur par défaut) affiche le guide au prochain démarrage, et une version plus ancienne le réaffiche après une mise à jour. Gérée par la case du guide ; remettez `""` pour le revoir.

### Raccourcis clavier
Un bouton du pied de page ouvre la liste complète. Principaux : Espace (tout jouer/arrêter), Shift+Espace (panic), 1–8 (déployer un synthé), Ctrl/Cmd+1–8 (lecture/arrêt), Alt+1–8 (mute), Ctrl/Cmd+Alt+1–8 (retour au début), Ctrl/Cmd+S / O (sauver / ouvrir un fichier), Ctrl/Cmd+Z / Shift+Z (annuler / rétablir), Ctrl/Cmd+M (projection), Échap (annuler), Entrée (appliquer recadrage/transformation).

### Mises à jour automatiques
- Vérification silencieuse au démarrage et manuelle depuis le pied de page ; le bouton reçoit une pastille et le titre affiche la nouvelle version.
- « Installer et redémarrer » télécharge le paquet signé, le vérifie par rapport à la clé publique minisign de l'app, l'installe et relance. Seules les releases stables publiées sont suivies.
- **Configuration initiale** — `cargo tauri signer generate -w ~/.tauri/wysiwyl.key`, placez la clé publique dans `tauri.conf.json` (`plugins.updater.pubkey`) et la clé privée + son mot de passe dans les secrets CI `TAURI_SIGNING_PRIVATE_KEY` / `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`. Les builds macOS sont signés en ad-hoc (`signingIdentity: "-"`), donc Gatekeeper demande toujours au premier lancement.

## Stack technique
- **Tauri 2** (application desktop + IPC front/back), **Rust 2021** (traitement d'image, état, MIDI temps réel), **HTML/SCSS/JS vanilla** (sans framework ni bundler).
- Crates : `tauri`, `tauri-plugin-dialog`, `tauri-plugin-opener`, `tauri-plugin-updater`, `image`, `midir`, `crossbeam-channel`, `serde` / `serde_json`, `base64`.

## Conventions frontend
- HTML/SCSS/JS pur : classes utilitaires (`_utilities.scss`, chargées en dernier) + classes de composants (un fichier par zone) + classes d'état à l'exécution (`.hidden`, `.active`, `.locked`…).
- Les `id` ne sont que des hooks `querySelector` — le CSS ne cible jamais un id ; les éléments répétés utilisent des classes et `data-synth-id`.
- Couleurs sémantiques : bleu = actif, rouge = lecture / confirmation destructive, vert = confirmation transitoire.
- `styles.scss` est le point d'entrée ; son ordre de `@use` est l'ordre de la cascade. Le markup dynamique vit dans `src/templates/*.html`, chargé par `js/core/templates.js` et cloné par `main.js`.
- Le CSS compilé est commité : après une modification du SCSS, lancez `sass scss/styles.scss:css/styles.css scss/mirror.scss:css/mirror.css` depuis `src/` (Node.js non requis).

## Installation
- [Rust](https://www.rust-lang.org/tools/install) avec Cargo, les dépendances système de Tauri, et le CLI (`cargo install tauri-cli`). Node.js n'est pas requis.

## Utilisation
```bash
cargo tauri dev     # développement
cargo tauri build   # version distribuable
npm test            # tests JS — cargo test pour les tests Rust
```
Dans l'application : chargez une image et réglez la grille et les ajustements ; ajoutez des synthétiseurs et choisissez un port, un canal et une couleur ; tracez des zones ; appuyez sur Play (ou « tout jouer ») ; sauvegardez la session dans un fichier `.wysiwyl`.

Nouveau sur Wysiwyl ? Le guide affiché au premier lancement (bouton livre du pied de page pour le rouvrir) parcourt les cinq étapes ; la version écrite est dans [docs/QUICKSTART.fr.md](docs/QUICKSTART.fr.md).

## Structure du projet
```text
wysiwyl/
├── LICENSE
├── README.md / README.fr.md
├── package.json
├── docs/                   # guides de démarrage (EN/FR), rapport de performance
├── src/
│   ├── index.html          # fenêtre principale
│   ├── viewer.html         # fenêtre de projection
│   ├── assets/  fonts/  i18n/
│   ├── css/                # styles compilés (+ .min)
│   ├── scss/               # _variables, _mixins, _fonts, _reset, _utilities, components/
│   ├── templates/          # carte / onglet / plage de notes de synthé, guide de démarrage
│   └── js/
│       ├── main.js
│       └── audio/  core/  image/  mirror/  session/  synth/
└── src-tauri/
    ├── Cargo.toml
    ├── tauri.conf.json
    └── src/
        ├── main.rs  lib.rs  state.rs  error.rs
        ├── config.rs  session.rs  image_processing.rs
        ├── synth.rs  metronome.rs  midi.rs  updater.rs
        └── fsutil.rs  gate.rs  locks.rs  zone.rs  recovery.rs
```

Le backend expose des commandes Tauri pour charger et ajuster les images, gérer les synthétiseurs (zones, lecture, MIDI, mode, tempo, longueurs de note, plages, gammes…), piloter le métronome, persister la configuration et les sessions, et vérifier/installer les mises à jour.

## Licence
GNU GPL v3 — libre d'utilisation, de modification et de redistribution, à condition que toute œuvre dérivée soit également publiée sous GPLv3 avec ses sources. Voir le fichier [LICENSE](LICENSE).
