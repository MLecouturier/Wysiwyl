# Wysiwyl — Guide de démarrage

*[English](QUICKSTART.md)*

Wysiwyl transforme une image en musique : un ou plusieurs synthétiseurs
parcourent l'image colonne après colonne, et chaque pixel devient une note — sa
teinte choisit la hauteur, sa luminosité le rythme. Cinq étapes suffisent pour
passer d'une fenêtre vide à quatre synthés qui jouent ensemble.

Le même guide s'ouvre dans l'application au premier lancement, et de nouveau
après chaque mise à jour (bouton livre du pied de page pour le rouvrir à tout
moment). Les captures montrent l'interface anglaise.

## 1. Charger une image

La fenêtre s'ouvre vide : la visionneuse attend une image, et aucun synthé
n'est encore listé.

![Wysiwyl au démarrage, aucune image chargée](wysiwyl_1.png)

**Parcourir** (en bas à gauche de la visionneuse) ouvre une image — png, jpg,
jpeg, bmp ou gif — ou une session `.wysiwyl`. La grille suit l'image : un pixel
de l'image est une note.

![Une image chargée, la grille à la taille d'origine](wysiwyl_2.png)

**Colonnes** règle la largeur de cette grille en pixels. Moins de colonnes,
c'est des pixels plus gros et moins de notes : ci-dessous, 207 colonnes
transforment la photo en mosaïque jouable. Double-cliquez sur le nombre pour
saisir une valeur exacte.

![La même image avec la grille réduite à 207 colonnes](wysiwyl_3.png)

Les curseurs de réglage (luminosité, contraste, postérisation…) modifient
l'image que lisent les synthés, pas le fichier : c'est une façon de sculpter la
musique.

## 2. Ajouter un synthé

Le bouton **+** de l'en-tête Synth·s ajoute un synthétiseur. Chacun possède
trois choses :

- sa **sortie MIDI** : le port vers lequel partent les notes, et le canal sur
  ce port ;
- sa **couleur**, qui sert à dessiner ses zones et son surlignage sur l'image ;
- son **mode** : *Monophonique* joue la teinte comme une seule note,
  *Polyphonique* lit le rouge, le vert et le bleu séparément et joue un accord
  d'une à trois notes.

![Une seule carte de synthé, aucune zone tracée](wysiwyl_4.png)

Rien ne sonne encore : un synthé sans zone ne lit rien.

## 3. Dessiner des zones

Armez un outil de zone sur la carte — **rectangle**, **lasso** ou **baguette
magique** — puis glissez sur l'image. Seuls les pixels situés dans les zones
joueront.

![Deux zones sur l'image : un lasso autour du graffiti, un rectangle sur les bandes](wysiwyl_5.png)

Tant qu'un outil est armé :

- **glisser** ajoute des pixels aux zones ;
- **Alt+glisser** retire des pixels ;
- **Maj+glisser** bascule des silences (un pixel qui garde sa place dans le
  rythme mais ne sonne pas).

Le champ de tolérance de la baguette magique règle l'écart accepté par rapport
à la couleur cliquée.

## 4. Multiplier les synthés

Ajoutez d'autres synthés et donnez à chacun sa zone : ils jouent ensemble,
chacun avec son port, son canal, sa couleur, sa gamme et sa plage de notes. Ici,
quatre synthés surveillent quatre parties différentes de l'image.

![Quatre synthés, chacun avec sa zone](wysiwyl_6.png)

## 5. Jouer

Appuyez sur **Espace** — ou sur le bouton **Tout lire** — et l'image est lue
colonne après colonne, au tempo. Chaque synthé joue sa zone avec son propre
ratio de tempo.

![Les quatre synthés en lecture](wysiwyl_7.png)

**Maj+Espace** est le kill switch : tout s'arrête et toutes les notes sont
coupées d'un coup. L'ouverture d'un autre fichier est verrouillée pendant la
lecture.

### Pas de son ?

Wysiwyl n'envoie que du MIDI — il ne produit aucun son par lui-même. Un synthé
reste muet tant qu'un instrument n'écoute pas le port qu'il cible :

- un instrument logiciel ou un **DAW**, à l'écoute d'un port vers lequel
  Wysiwyl envoie ;
- sous macOS et Linux, l'application publie aussi son propre port virtuel, nommé
  **Wysiwyl**, que le DAW voit comme une entrée MIDI ;
- Windows n'a pas de ports virtuels : installez
  [loopMIDI](https://www.tobias-erichsen.de/software/loopmidi.html) et faites
  passer Wysiwyl par ce port.

## Aller plus loin

- **Sauvegardez la session** dans un fichier `.wysiwyl` : l'image, les réglages,
  les LFO et chaque synthé avec ses zones tiennent dans un seul fichier
  autonome.
- Les **LFO** (sous l'image) modulent la luminosité, le contraste et les autres
  réglages en direct : une image fixe devient une partition qui bouge.
- Les **scènes** enregistrent des combinaisons de synthés et les lancent
  ensemble, au temps ou à la mesure suivante.
- Le **bouton d'aide** du pied de page transforme les infobulles en
  explications : survolez un contrôle pour lire ce qu'il fait.

Retour au [README](../README.fr.md) · [Raccourcis clavier](../README.fr.md#raccourcis-clavier)
