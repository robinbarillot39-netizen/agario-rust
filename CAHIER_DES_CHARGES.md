# Cahier des charges — Clone d'Agar.io multijoueur en Rust

## 1. Objectif du projet
Développer un jeu multijoueur temps réel inspiré d'Agar.io avec un backend performant en **Rust**, accessible via navigateur web, et déployé depuis **GitHub** sur le serveur domestique `robibougaming` (`192.168.1.39`).

## 2. Périmètre fonctionnel (MVP)
### 2.1 Gameplay de base
- **Arène 2D** de taille fixe (ex. `4000 × 4000` unités) avec bordures.
- **Cellules joueurs** :
  - Déplacement fluide vers le curseur de la souris (vitesse inversement proportionnelle à la masse).
  - Pseudo choisi à la connexion + couleur aléatoire.
  - Absorption de pastilles (nourriture) générées en continu sur la carte.
  - Absorption d'autres joueurs si la masse est supérieure d'au moins 10–20 %.
- **Mécaniques avancées** :
  - **Split (Espace)** : division d'une cellule en deux avec impulsion, puis fusion après cooldown.
  - **Eject mass (`W`)** : éjection d'une boule de masse devant soi.
  - **Virus** : obstacles qui divisent les grosses cellules.
- **HUD & Interface** :
  - Écran d'accueil (pseudo, bouton *Jouer*).
  - Classement en direct (Top 10) + score/masse personnelle.
  - Écran de fin de partie (temps survécu, masse max, *Rejouer*).

### 2.2 Multijoueur & Temps réel
- **Serveur autoritaire** en Rust (physique, collisions et scores calculés côté serveur).
- **Tickrate** : 20 à 30 Hz.
- **Réseau** : WebSockets (`ws://` / `wss://`), encodage léger.
- **Client web** : HTML5 Canvas 2D à 60 FPS avec interpolation côté client.

## 3. Contraintes techniques (`robibougaming`)
- **Empreinte RAM cible** : < 100 Mo.
- **Partitionnement spatial** : grille spatiale (*Spatial Hash Grid*) + *viewport culling*.
- **Stack recommandée** : `axum` + `tokio` + `serde`.
- **Déploiement** : service `systemd` dédié (`agario.service`), compilation CI via GitHub Actions pour préserver l'eMMC de 27 Go.

## 4. Jalons
1. **Jalon 1 — Socle & Déploiement** : serveur `axum` minimal, page HTML Canvas, CI GitHub Actions + service `systemd`.
2. **Jalon 2 — MVP Jouable** : WebSocket, déplacement, pastilles, collisions, Top 10.
3. **Jalon 3 — Mécaniques Agar.io** : Split, éjection de masse, virus, viewport culling, interpolation.
4. **Jalon 4 — Finitions** : bots IA, skins/sons, monitoring basique.
