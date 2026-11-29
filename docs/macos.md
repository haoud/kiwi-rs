# Compiler et lancer Kiwi sur macOS

Ce guide part d'un Mac sans aucun outil de développement et va jusqu'au
lancement de Kiwi dans QEMU. Il fonctionne sur les Mac **Apple Silicon**
(puces M1, M2, M3, M4…) comme sur les Mac **Intel**. Compte environ 20 à 30
minutes, surtout des téléchargements.

Toutes les commandes se tapent dans le **Terminal**. Pour l'ouvrir : appuie sur
<kbd>Cmd</kbd> + <kbd>Espace</kbd>, tape `Terminal`, puis <kbd>Entrée</kbd>.
Copie chaque bloc de commandes, colle-le dans le Terminal
(<kbd>Cmd</kbd> + <kbd>V</kbd>) et valide avec <kbd>Entrée</kbd>.

> [!NOTE]
> Il faut **macOS 13 (Ventura) ou plus récent**. Pour vérifier :
> menu  > *À propos de ce Mac*.

## En résumé

Pour ceux qui connaissent déjà, voici tout le guide en quelques lignes :

```sh
xcode-select --install                     # git, make, compilateur C
/bin/bash -c "$(curl -fsSL https://raw.githubusercontent.com/Homebrew/install/HEAD/install.sh)"
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
git clone https://github.com/haoud/kiwi-rs.git && cd kiwi-rs
brew bundle                                # qemu et xorriso
make run
```

Les étapes ci-dessous expliquent chacune de ces commandes.

## 1. Savoir quel type de Mac tu as

```sh
uname -m
```

- `arm64` : Mac **Apple Silicon**.
- `x86_64` : Mac **Intel**.

La différence n'a d'importance qu'à l'étape 3 (Homebrew) et pour la vitesse de
QEMU (voir [plus bas](#apple-silicon-et-intel)).

## 2. Installer les outils en ligne de commande d'Apple

Ils fournissent `git` (pour récupérer le code), `make` (pour lancer la
compilation) et `clang` (un compilateur C, utilisé pour compiler l'outil du
chargeur de démarrage Limine).

```sh
xcode-select --install
```

Une fenêtre s'ouvre : clique sur **Installer** et accepte la licence. Il n'est
pas nécessaire d'installer Xcode en entier. Une fois terminé, vérifie :

```sh
git --version
make --version
```

> [!TIP]
> Si la commande répond *« command line tools are already installed »*, ils
> sont déjà là : passe à l'étape suivante.

## 3. Installer Homebrew

[Homebrew](https://brew.sh/fr/) est le gestionnaire de paquets le plus utilisé
sur macOS : il sert à installer QEMU et xorriso, comme `apt` sous Linux.

```sh
/bin/bash -c "$(curl -fsSL https://raw.githubusercontent.com/Homebrew/install/HEAD/install.sh)"
```

Le script demande ton mot de passe de session (rien ne s'affiche quand tu le
tapes, c'est normal) puis <kbd>Entrée</kbd> pour confirmer.

**Sur un Mac Apple Silicon uniquement**, Homebrew s'installe dans
`/opt/homebrew`, que le Terminal ne connaît pas encore. À la fin, le script
affiche une section *« Next steps »* avec ces commandes, à lancer une fois :

```sh
echo 'eval "$(/opt/homebrew/bin/brew shellenv)"' >> ~/.zprofile
eval "$(/opt/homebrew/bin/brew shellenv)"
```

Sur un Mac Intel, Homebrew s'installe dans `/usr/local`, déjà connu : il n'y a
rien à faire.

Vérifie que tout fonctionne :

```sh
brew --version
```

## 4. Installer Rust avec rustup

Kiwi utilise une version *nightly* précise de Rust, choisie dans
`kernel/rust-toolchain.toml`. `rustup` la télécharge automatiquement lors de
la première compilation, avec la cible `x86_64-unknown-none` et `rust-src`.

```sh
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
```

Quand le script pose la question, tape `1` (installation par défaut) puis
<kbd>Entrée</kbd>. Ensuite, pour que le Terminal actuel trouve `cargo` :

```sh
source "$HOME/.cargo/env"
cargo --version
```

Les prochains Terminals le trouveront tout seuls.

> [!WARNING]
> N'installe pas Rust avec `brew install rust` : cette version ne gère pas les
> toolchains nightly ni les cibles supplémentaires dont le noyau a besoin. Si
> tu l'as déjà installée, retire-la avec `brew uninstall rust`.

## 5. Récupérer le code de Kiwi

Range le projet dans un dossier qui n'est **pas** synchronisé avec iCloud
(évite *Bureau* et *Documents* si « Bureau et Documents iCloud » est activé) :
la compilation crée des milliers de fichiers dans `kernel/target`. Par
exemple, dans `~/Developer` :

```sh
mkdir -p ~/Developer
cd ~/Developer
git clone https://github.com/haoud/kiwi-rs.git
cd kiwi-rs
```

## 6. Installer QEMU et xorriso

Depuis le dossier `kiwi-rs`, le fichier [`Brewfile`](../Brewfile) liste les
paquets nécessaires :

```sh
brew bundle
```

C'est équivalent à `brew install qemu xorriso`. QEMU émule un PC x86_64 dans
lequel le noyau démarre, et xorriso fabrique l'image ISO amorçable.

## 7. Compiler

```sh
make build
```

La première fois, c'est long (plusieurs minutes) : `rustup` télécharge la
toolchain nightly, puis Cargo télécharge et compile les dépendances. Les fois
suivantes, seules les modifications sont recompilées.

## 8. Lancer Kiwi dans QEMU

```sh
make run
```

Au premier lancement, le script télécharge et compile Limine (le chargeur de
démarrage) dans `bin/src/limine`, puis crée l'image `bin/kiwi.iso`. Une
fenêtre QEMU s'ouvre avec l'écran de Kiwi, et les journaux du noyau
s'affichent dans le Terminal (QEMU redirige le port série vers lui).

Pour lancer la console de débogage (interface texte avec commandes) :

```sh
make run-debug
```

Bon à savoir dans la fenêtre QEMU :

- **Quitter** : ferme la fenêtre, ou appuie sur <kbd>Ctrl</kbd> + <kbd>C</kbd>
  dans le Terminal.
- **Libérer la souris** si QEMU l'a capturée : <kbd>Ctrl</kbd> +
  <kbd>Option</kbd> + <kbd>G</kbd>.
- **Clavier AZERTY** : le noyau démarre en QWERTY. Dans la console de
  débogage, tape `keyb fr`. QEMU transmet la position physique des touches
  comme un clavier de PC : quelques symboles d'un clavier AZERTY Mac (comme
  `@` ou `<`) ne sont pas à la même place que sur leur étiquette.

> [!TIP]
> Sur macOS, la fenêtre de QEMU utilise l'affichage natif (`cocoa`) au lieu de
> SDL, qui n'est pas inclus dans le QEMU de Homebrew. Pour en choisir un autre :
> `KIWI_DISPLAY=<affichage> make run`.

## 9. Lancer les tests

```sh
make test
```

Les tests du noyau démarrent Kiwi dans QEMU sans fenêtre, et ceux de la console
de débogage tournent directement sur le Mac. Voir
[kernel/tests/README.md](../kernel/tests/README.md) pour le détail.

## Récapitulatif des commandes

| Commande           | Effet                                                    |
| ------------------ | -------------------------------------------------------- |
| `make build`       | Compile le noyau                                         |
| `make run`         | Compile, crée l'ISO et lance Kiwi dans QEMU               |
| `make run-debug`   | Pareil, avec la console de débogage                      |
| `make test`        | Lance tous les tests                                     |
| `make lint`        | Vérifie le formatage et les lints (rustfmt, clippy)      |
| `make clean`       | Supprime les fichiers de compilation                     |

Pour mettre à jour le code plus tard : `git pull`, puis `make run`.

## Apple Silicon et Intel

Kiwi est un noyau **x86_64**. Sur un Mac Apple Silicon (ARM), QEMU ne peut pas
utiliser la virtualisation matérielle : il émule entièrement le processeur
(mode TCG). Ça fonctionne très bien, mais c'est plus lent qu'une vraie machine
x86_64. Les tests sont de toute façon prévus pour ce mode, c'est aussi celui de
l'intégration continue.

La compilation, elle, est rapide sur les deux : Rust compile pour la cible
x86_64 depuis n'importe quel Mac, avec son propre éditeur de liens
(`rust-lld`), sans outil supplémentaire.

## En cas de problème

| Message                                                  | Solution |
| -------------------------------------------------------- | -------- |
| `zsh: command not found: brew`                           | Sur Apple Silicon, lance les deux commandes `eval` de l'[étape 3](#3-installer-homebrew), puis ouvre un nouveau Terminal. |
| `zsh: command not found: cargo`                          | Lance `source "$HOME/.cargo/env"` ou ouvre un nouveau Terminal. |
| `xcrun: error: invalid active developer path`            | Les outils d'Apple ont été retirés (souvent après une mise à jour de macOS) : relance `xcode-select --install`. |
| `qemu-system-x86_64: command not found` ou `xorriso: command not found` | Relance `brew bundle` depuis le dossier `kiwi-rs`. |
| `realpath: command not found`                            | macOS est trop ancien : il faut macOS 13 ou plus récent. |
| Erreur pendant *« Building limine... »*                  | Supprime le dossier avec `rm -rf bin/src/limine` et relance `make run`. |
| Une erreur Rust incompréhensible après un `git pull`     | Lance `make clean`, puis recompile. |

## Pour aller plus loin : un éditeur

[Visual Studio Code](https://code.visualstudio.com/) avec l'extension
**rust-analyzer** fonctionne directement : le dépôt contient déjà sa
configuration dans `.vscode/`.

```sh
brew install --cask visual-studio-code
code .
```
