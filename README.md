# Liasse

Gestion de documents numérisés pour Windows, rapide et légère, écrite en Rust.
Liasse reprend les usages de PaperPort 14 (bureau de vignettes, piles, annotations,
recherche) avec un code et une identité visuelle originaux.

« Liasse » est un nom provisoire. Projet indépendant, sans lien avec Tungsten Automation.

## Ce qui marche aujourd'hui

- **Bureau** : vos dossiers Windows tels quels, en vignettes ou en liste, avec couleurs.
  Un document se glisse dans un dossier pour le déplacer, sur un autre pour les empiler.
- **Ruban** : les onglets de PaperPort 14, et leurs boutons dans le même ordre.
- **Dossiers de PaperPort** : ceux d'un PaperPort installé sont retrouvés seuls, sans rien déplacer.
- **Numérisation** : par le pilote Windows (WIA) du scanner ou du multifonction, vitre ou chargeur ;
  pages redressées et nettoyées, nom et dossier proposés d'après le texte, profils à garder.
- **Impression** : par la fenêtre d'impression de Windows.
- **Échéances** : dates « à payer avant le » lues dans les documents, annoncées une semaine avant ; rappels posés à la main.
- **Doublons** : copies exactes et documents au même texte.
- **Mode simplifié** : quelques très gros boutons. **Aide** intégrée (F1), qui retrouve aussi un bouton.
- **Import** : PDF, JPEG, PNG, TIFF (y compris plusieurs pages), BMP, GIF, WebP.
- **Aperçus** : Word, Excel, PowerPoint, LibreOffice, vidéos et tout ce que Windows sait montrer.
- **Scans** : leur texte est lu en arrière-plan, sur l'ordinateur, puis se cherche et se copie.
- **Retouche** : redresser, blanchir, effacer bords noirs, trous et taches, recadrer, régler.
- **Mise à jour** : cherchée à chaque lancement (réglable), installée d'un clic depuis l'onglet Aide.
- **Visionneuse** : une fenêtre par document, que sa croix ferme seule ; zoom, pages à la suite, seules ou par deux, signets et liens, recherche surlignée.
- **Protection et formulaires** : mot de passe et permissions (AES 256 bits) ; formulaires remplis sur place, totaux compris.
- **Pages** : empiler, séparer, déplacer, tourner, insérer, extraire, supprimer.
- **Annotations** PDF standard : surligneur, crayon, trait, flèche, cadre, texte, note, tampon (texte, date ou image). On les déplace, redimensionne, modifie et copie après coup.
- **Recherche** dans le contenu de toute la bibliothèque, sans tenir compte des accents : phrase, mots entiers, majuscules, fautes acceptées, propriétés au choix.
- **Annuler** (Ctrl+Z) et **Rétablir** (Ctrl+Y) pour les opérations sur les fichiers.
- **Dossiers** : copier, déplacer ou supprimer en entier, notes données aux nouveaux documents.
- **Envoyer vers** : courriel, destinataires habituels, Word, Excel, Paint et vos autres programmes.
- **Enregistrer sous** PDF, Word, Excel, texte, CSV, JPEG, PNG, TIFF ou BMP ; copier et coller avec l'Explorateur ; réparer un PDF.

Les scanners TWAIN et les fichiers MAX ne sont pas pris en charge :
[docs/options.md](docs/options.md) suit chaque option de PaperPort 14.

## Essayer

Chaque exécution du workflow « Windows » produit un paquet `Liasse-windows` : le
décompresser, puis lancer `liasse.exe`. `pdfium.dll` doit rester à côté.

Les réglages, l'index et le cache sont dans `%LOCALAPPDATA%\Liasse`. Vos documents
restent dans leurs dossiers, au format d'origine.

## Compiler

Il faut Rust 1.95 et [PDFium](https://github.com/bblanchon/pdfium-binaries/releases)
(`pdfium-win-x64.tgz`, version `chromium/8218`).

```powershell
$env:LIASSE_PDFIUM_DIR = "C:\chemin\vers\pdfium\bin"
cargo run --release
cargo test --workspace
cargo run --release -p liasse-core --example mesures
```

## Organisation

- `crates/liasse-core` : documents, fichiers, rendu, index. Aucune interface.
- `crates/liasse-devices` : scanners, imprimantes et réglages de PaperPort, par Windows.
- `crates/liasse-paint` : dessin de la fenêtre par le processeur, sans carte graphique ;
  seules les zones qui changent sont recalculées.
- `crates/liasse` : interface (egui). `command.rs` liste toutes les commandes ; le ruban,
  les menus et les raccourcis en découlent.

Principes : l'interface n'attend jamais un disque ni un rendu ; seul ce qui est visible
est calculé ; un fichier est toujours écrit à côté puis renommé ; rien n'est supprimé
avant que son remplaçant soit écrit.
