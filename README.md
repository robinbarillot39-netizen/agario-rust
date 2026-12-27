# agario-rust (Agarob)

POC multijoueur temps réel inspiré d'Agar.io en **Rust** (`axum` + WebSockets + Canvas 2D), sans bots, avec répondeur **mDNS** (`agarob.local`) intégré.

## Accès sur le réseau local
* **Jeu** : http://agarob.local (ou `http://192.168.1.39`)
* **Santé** : http://agarob.local/health

## Contrôles
* **Souris / tactile** : diriger sa cellule
* **Espace** : diviser sa cellule (split)
* **W** : éjecter de la masse

## Développement local
```bash
BIND_ADDR=127.0.0.1:8080 MDNS_HOST=off cargo run
```

## Déploiement sur `robibougaming`
Copier `.env.example` vers `.env` (jamais commité), renseigner les accès, puis lancer :
```bash
./deploy.sh
```

## Documentation
* [Cahier des charges](./CAHIER_DES_CHARGES.md)
