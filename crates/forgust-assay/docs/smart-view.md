# Smart View — vue intelligente du code pour une forge git

Mis à jour le 2026-11-24 (Forgust 0.7.0)

## L'idée

La Smart View analyse le code d'un repo et le découpe en blocs : build Docker, partie Web, BDD, API, CI, etc. Chaque bloc affiche ses dépendances et les personnes du projet qui le connaissent bien, pour savoir à qui demander des infos.

Elle répond à la vraie question qu'on se pose en arrivant sur un repo : « c'est quoi les morceaux, et à qui je demande ? ». Aucune forge ne le fait vraiment aujourd'hui. Les outils proches (Backstage, Sourcegraph) sont séparés de la forge et demandent beaucoup de configuration.

## Pourquoi c'est fort

- **Deux idées en une** : elle combine la carte du savoir (qui connaît quoi) et la visite guidée du repo dans une seule vue concrète.
- **Deux publics** : le nouveau venu comprend le projet, l'équipe sait qui solliciter.
- **Détection largement automatique** : `Dockerfile`, `docker-compose`, `Cargo.toml`, `package.json`, dossiers de migrations, charts Helm, manifestes Kubernetes, rôles Ansible, modules Terraform, projets Pulumi, etc.

## Pièges à anticiper

- **Fiabilité** : la détection automatique se trompe souvent sur les monorepos. Un fichier de surcharge, `assay.toml` à la racine du repo, corrige les noms et les limites des blocs (voir « Le socle en détail »).
- **Fraîcheur** : la vue doit se recalculer à chaque push, sinon on cesse vite de lui faire confiance. Forgust la recalcule à chaque nouveau commit de la branche par défaut et de chaque merge request ouverte (voir « Dans Forgust »), et la page dit quand la carte montrée est en retard sur le dernier commit.
- **Perception du « qui connaît »** : elle peut être vécue comme de la surveillance ou du classement. La présenter comme « personnes à contacter », basée sur l'activité récente et les revues, jamais comme un score. Chacun peut se retirer ou se déclarer référent.

## Stratégie

Presque tout repose sur deux briques : savoir à quel bloc appartient chaque fichier, et connaître le graphe entre les blocs. Les fonctionnalités sont donc classées selon ce qui dépend de ces deux briques.

Le moteur de détection se construit d'abord comme une lib et une CLI indépendantes, qui tournent sur n'importe quel repo, même hébergé sur GitHub ou GitLab. On vérifie la qualité de la détection sur de vrais projets avant de l'intégrer à la forge. Il vit maintenant dans Forgust, comme une crate du workspace (`crates/forgust-assay`), et sa CLI tourne toujours sur n'importe quel repo.

## Le socle en détail : assay

Le moteur s'appelle **assay** (`crates/forgust-assay`) : une crate Rust, bibliothèque et CLI.
- `assay map <repo>` imprime la carte en JSON ; `--text` en donne un résumé lisible, pour vérifier la détection à l'œil sur un vrai repo.
- `assay view <repo> --open` en fait une page HTML, sans rien à charger, qu'on regarde dans le navigateur. Les blocs y sont des cartes, rangées de gauche à droite, de ce qui a besoin vers ce dont on a besoin. Un clic sur un bloc fait ressortir ses liens et montre ses langages, ses personnes à contacter, ses jobs et ce qui le déclare. Elle sert à vérifier la détection sur n'importe quel repo, hors de toute forge.
- En bibliothèque, `forgust_assay::map` fait la carte d'un dossier, et `forgust_assay::map_snapshot` celle d'un repo sans copie de travail : on lui passe les chemins, le texte des fichiers que retient `forgust_assay::reads` (manifestes, CI, CODEOWNERS, `assay.toml`) et l'historique. `forgust_assay::report::report_asked` fait le rapport que garde une forge : la carte du commit, ceux de ses chemins qui sont des fichiers, les adresses de qui s'est retiré, et, si on les demande, l'historique ou ce qui change depuis la base d'une merge request. C'est ce que fait le serveur de Forgust.
- Un fichier n'est lu que s'il en est un, ou un lien vers un fichier du repo : un lien qui en sort peut pointer n'importe où sur la machine qui fait la carte (les secrets d'un serveur, `/dev/zero`). Un fichier de plus de 16 Mio n'est pas lu.

**L'image** (`ghcr.io/forgust-dev/forgust-assay`, `crates/forgust-assay/Dockerfile`) est publiée avec Forgust sous la même version, comme celle du reviewer : Alpine, `git`, les autorités de certification et `assay`, sous l'utilisateur 10001, sans entrypoint (le runner Docker de GitLab lance le script du job dans un shell). `git` y lit un clone qui appartient à un autre utilisateur, sans quoi la carte n'aurait pas ses personnes. Forgust n'en a pas besoin ; elle sert telle quelle dans la CI de n'importe quelle forge (exemple dans le README de la crate).

### Ce qu'est un bloc

Un bloc est une partie du repo qu'on construit, fait tourner ou déploie à part, et qu'une personne peut connaître. Son type (`kind`) dit ce qui l'a révélé, et ses racines (`roots`) sont les dossiers ou fichiers dont les fichiers sont les siens.

| Type | Révélé par | Racine |
| --- | --- | --- |
| `rust` | un `Cargo.toml` avec `[package]` | son dossier |
| `node` | un `package.json`, sauf la racine d'un workspace (npm, Yarn, pnpm, Lerna), qui ne fait que regrouper des paquets : elle en est un quand un cinquième du code de son dossier est le sien, ou quand un `pnpm-workspace.yaml` n'a pas de `packages`, ou en a un qui nomme `.` | son dossier |
| `python` | un `pyproject.toml` de projet (`[project]` ou Poetry), un `setup.py` (pas un module de ce nom dans un paquet : `shop/models/setup.py`), un `setup.cfg` | son dossier |
| `go` | un `go.mod` | son dossier |
| `code` | un projet que dit un fichier de build : le `pom.xml` de Maven, le `build.gradle(.kts)` de Gradle (Java, Kotlin, Scala), un fichier de projet .NET (`.csproj`, `.fsproj`, `.vbproj`), un `CMakeLists.txt` qui ajoute une cible, le `.pro` de qmake, un `vcpkg.json`, le `.vcxproj` de Visual C++ ; celui qui ne fait que regrouper les autres (un parent Maven, la racine d'un build Gradle, le `subdirs` de qmake, un `CMakeLists.txt` qui n'ajoute que des dossiers) seulement s'il a du code à lui ; aucun dans le code des autres (`third_party/`, `external/`…, une version d'une bibliothèque C ou C++ copiée en entier : `lib/gtest-1.7.0/`), dans ce qui construit le build (le `buildSrc/` de Gradle) ni dans les dossiers des plateformes d'une app Flutter, React Native ou Capacitor (`android/app`). Sinon, le code qu'aucun de ces fichiers ne dit (PHP, Ruby, Swift, scripts…) | le dossier de son fichier de build ; sinon les dossiers qu'il remplit : le repo, un dossier où se construit une image, ou les quelques dossiers qui contiennent presque tout un langage |
| `migrations` | un dossier `migrations` (Rails : `db/migrate`, Flyway : `db/migration`) avec du SQL, des fichiers nommés par leur version (`0001_initial.py`) ou ceux d'Alembic, hors des tests et des exemples | ce dossier |
| `docker` | un `Dockerfile` (`Containerfile`, `x.Dockerfile`, `Dockerfile.x`) | le fichier et son `.dockerignore` |
| `service` | un service d'un fichier compose, hors piles de test (`tests/`, `e2e/`, `compose.test.yml`) | aucune : seul le compose le déclare |
| `helm` | un `Chart.yaml` | son dossier |
| `kubernetes` | un dossier Kustomize (`kustomization.yaml`), avec les bases et overlays dont il part ou qui partent de lui ; un dossier de manifestes (`k8s/`, `kubernetes/`, `kube/`, `manifests/`) qu'aucun chart ni dossier Kustomize ne contient | le dossier qui les contient tous ; le plus haut dossier de manifestes |
| `ansible` | un rôle (`roles/<nom>/`, avec son `tasks/main.yml` ou son `meta/main.yml`), une collection (`galaxy.yml`), les playbooks autour des rôles (le dossier d'`ansible.cfg`, sinon celui qui contient `roles/`) | son dossier |
| `terraform` | un dossier de fichiers `.tf` (ou `.tofu`) : un module | son dossier |
| `pulumi` | un `Pulumi.yaml` ; il remplace le paquet que fait son dossier (`package.json`, `pyproject.toml`, `go.mod`) : c'est un programme, pas une bibliothèque | son dossier |
| `ci` | `.forgust/workflows/`, `.gitlab-ci.yml`, `.github/workflows/` et les autres CI connues | ces fichiers |
| `docs` | le dossier `docs/` de la racine | ce dossier |
| `other` | déclaré dans `assay.toml` | ses `paths` |

- **Un dossier est au langage qui le remplit** : un manifeste dit ce qui peut s'y construire, pas de quoi il est fait. Le `package.json` à côté d'un serveur en Go est le bloc de son dossier web, ou n'en est pas un s'il ne tient que son formateur de code. Ni les tests, ni les exemples, ni les scripts, ni ce qu'un outil écrit ne comptent. Un bloc `code` que dit un fichier de build porte le nom que ce fichier donne à son projet : l'artefact Maven, le dossier Gradle (le `rootProject.name` à la racine du build), le fichier de projet .NET (de plusieurs dans un dossier, celui qui porte son nom), le `project()` de CMake sinon sa première cible, le `TARGET` de qmake sinon le nom du fichier, le port vcpkg. Un autre bloc `code` porte le nom de son dossier, ou du repo s'il en est le tout. Les fichiers `.h` sont du langage des sources C, C++ ou Objective-C à côté d'eux ; ceux d'une bibliothèque faite seulement d'en-têtes, de celui des sources du repo ; les autres sont du C.
- **Un fichier appartient au bloc dont la racine est la plus profonde** parmi celles qui le contiennent : les migrations de `forgust-db` vont au bloc du schéma, le reste de la crate à la crate. Un bloc imbriqué nomme son `parent`. Les fichiers hors de tout bloc (README, LICENSE, manifeste du workspace…) sont comptés à part.
- **Exclus par défaut** : les dossiers `fixtures`, `testdata`, `examples`, `vendor`, `node_modules`, `third_party`, `.terraform`, et le cache `.sqlx`. Ce sont des données de test ou des exemples qui ressemblent à de vrais projets, du code d'autres gens (les modules que Terraform télécharge), ou des fichiers générés.
- **L'identifiant** (`id`) est le nom du paquet ou du service en minuscules et tirets (`forgust-server`, `db`). C'est `image` pour le Dockerfile de la racine et `<dossier parent>-migrations` pour un schéma. En cas de doublon, le type s'ajoute (`api-service` à côté de la crate `api`). Il reste stable tant que le nom ne change pas : c'est lui qu'utilisent `assay.toml` et la forge.
- **Le rôle** (`role`) est une supposition, qu'`assay.toml` corrige :
  - pour un paquet, d'après son manifeste : `web` (React, Vue, Svelte, Vite, Leptos…), `api` (axum, actix-web, express, fastapi, gin…), `cli` (un binaire sans serveur web : `src/main.rs`, `bin`, `[project.scripts]`, `main.go` ou `cmd/`), `library` (ce qu'un autre importe : un paquet Rust ou Go sans binaire, un paquet npm qui a un `main` ou des `exports`, un projet Python qui a un `[build-system]`). Sans indice, pas de rôle : un outil npm qui n'a que des scripts, une app Python ;
  - pour un service, d'après son image : `database`, `cache`, `queue`, `search`, `storage`, `mail`. Un rôle Ansible l'a d'après son nom (`postgres` installe une base) et un chart de type `library` est une `library`.
- **La description** (`description`) dit en une ligne à quoi sert le bloc : celle de son manifeste (`description` de Cargo, npm, pyproject, d'un chart ou d'un projet Pulumi, le `meta/main.yml` d'un rôle Ansible, le label `org.opencontainers.image.description` d'un Dockerfile), ou celle qu'`assay.toml` lui donne, par exemple à un service compose ou à un module Go, qui n'en ont pas.

### Les liens

Un lien va de celui qui a besoin vers celui dont il a besoin. Il porte le fichier qui le dit (`via`) et une certitude :
- `declared` : un manifeste ou `assay.toml` le dit ;
- `inferred` : c'est une supposition, à afficher à part et à confirmer. `assay.toml` la confirme en la déclarant avec son type (`kind = "connects"`) : elle devient `declared`.

| Type | Lu dans |
| --- | --- |
| `uses` | une dépendance Cargo par chemin ou de workspace (pas les dev-dependencies), une dépendance npm vers un paquet du repo, la dépendance `file://` d'un chart, celle d'un rôle Ansible (`meta/main.yml`), un module Terraform qui appelle un module du repo (`source = "./modules/network"`), une dépendance Maven vers un artefact du repo (hors portée `test`), un `project(':core')` de Gradle (hors tests et benchmarks, et hors processeur d'annotations qui n'est qu'une vérification lancée par le compilateur, écrite avec l'API d'Error Prone), un `ProjectReference` .NET ou Visual C++, une dépendance vcpkg vers un port du repo |
| `builds` | les `COPY` et `ADD` d'un Dockerfile, vers un bloc dont il copie le dossier, le manifeste ou au moins un cinquième du code (depuis un dossier au-dessus du sien quand ce qu'il nomme y est, ou quand il est dans `docker/`) ; parmi les paquets Cargo copiés, seulement ceux que nomme son `cargo build -p` ou `--bin`, s'il en nomme : les autres ne sont là que pour que le workspace se résolve, ou comme dépendances, que `uses` montre déjà |
| `runs` | le `build` d'un service compose ; supposé : une image que nomment les values d'un chart, des manifestes Kubernetes ou les `images` d'un dossier Kustomize, des tâches Ansible, Terraform (`image = "…"`) ou la configuration d'une stack Pulumi, rapprochée par son nom de l'image construite dans le repo (`registry.example.com/shop/api:1.2` : celle dont le dossier du Dockerfile, le paquet ou le service compose s'appelle `api`) |
| `depends_on` | le `depends_on` d'un service compose |
| `connects` (supposé) | l'environnement d'un service qui nomme un autre service comme hôte : dans une adresse (`postgres://app@db:5432`, `host=db`), ou comme valeur d'une variable d'hôte (`REDIS_HOST=redis`) ; jamais comme valeur d'une autre variable (`POSTGRES_USER=forgust`) |
| `calls` | `assay.toml` : ce qu'aucun fichier ne dit, comme une app web qui appelle une API |

Les appels à l'exécution (Web → API, API → file de messages) ne se lisent pas de façon fiable dans le code. Ils viennent de l'environnement de compose (supposés) ou d'`assay.toml` (déclarés).

### Les personnes

- **Historique git** : les commits de l'année écoulée qui touchent le bloc, `.mailmap` appliqué, robots écartés (Dependabot, Renovate…). Deux adresses sous le même nom, ou deux noms sur la même adresse, sont une seule personne. Deux identités sans rien en commun ne se réunissent que par `.mailmap`.
- **Personnes déclarées** (`owners`) : les propriétaires CODEOWNERS d'au moins la moitié des fichiers du bloc, puis les référents d'`assay.toml`.
- **Bus factor** : le nombre de personnes qui ont fait au moins un cinquième des commits récents du bloc. À 1, une seule personne le connaît ; à 0, personne n'en a fait un cinquième : six personnes ou plus se le partagent.
- Chacun peut se retirer (`[people] exclude`, par un de ses noms ou une de ses adresses : il disparaît sous toutes ses identités) ou se déclarer référent.
- Le nombre de commits ordonne les contacts. Il s'affiche à côté de chacun, avec sa dernière modification, pour dire d'où vient le contact : jamais comme un score ou un rang.

### Le lien job → bloc, sans toucher au format de CI

Aucune clé `block:` n'est à écrire dans les workflows : une CI qui ne relance que ce qui a changé dit déjà quel job construit quoi. Le lien vient de deux sources :

1. **Les filtres de chemins** : un job qui ne tourne que sur `crates/forgust-server/**` appartient au bloc `forgust-server`. Pour un workflow de Forgust, ce sont les `paths` du job, sinon ceux de son workflow (`on.push`, `on.merge_request`) ; pour GitHub ou Forgejo, ceux du workflow ; pour GitLab, les `rules: changes` (ou `only: changes`), y compris ceux qu'un job hérite par `extends:`. Un chemin exclu (`!docs/**`) ne désigne aucun bloc. Un job sur un dossier de charts ou de modules (`deploy/helm/**`) va à chacun d'eux.
2. **`assay.toml`**, sinon : `jobs = ["rust-*", "web-build"]` sur le bloc, par nom ou par motif.

Un job de workflow se nomme `ci/test` : le nom de son fichier, puis sa clé dedans. Deux workflows peuvent avoir chacun un job `test`, et ce qu'un job affiche (son `name:`, les valeurs de sa `matrix`) n'est pas un nom sûr. `assay.toml` peut omettre le fichier (`rust-*` vaut aussi pour `ci/rust-test`).

Les blocs restent définis à un seul endroit, et la CI reste telle quelle.

### `assay.toml`

À la racine du repo. Les blocs y sont désignés par les identifiants qu'imprime `assay map`. Une clé inconnue est une erreur, pas un réglage ignoré en silence.

```toml
version = 1
exclude = ["bench/", "ci-conformance/"]   # en plus des exclusions par défaut

[blocks.forgust-server]          # un bloc détecté, corrigé
name = "API"
description = "L'API, l'interface web et le SSH"   # à quoi il sert, en une ligne
role = "api"
referents = ["@alice"]           # à contacter, en plus de l'historique
jobs = ["rust-*"]                # ses jobs de CI, par nom ou motif

[blocks.forgust-diff]
merge_into = "forgust-server"    # une partie d'un autre bloc

[blocks.forgust-gen-api]
ignore = true                    # pas un bloc : ses fichiers vont au bloc autour

[blocks.site]                    # un bloc qu'aucun manifeste ne donne
kind = "docs"
paths = ["site/"]

[[links]]                        # ce qu'aucun fichier ne dit (kind = "calls" par défaut)
from = "forgust-web"
to = "forgust-server"

[[links]]                        # un lien trouvé, mais faux
from = "image"
to = "forgust-bench"
remove = true

[[links]]                        # une supposition confirmée : elle devient declared
from = "forgust"
to = "mail"
kind = "connects"

[people]
exclude = ["quelquun@example.com"]  # par un nom ou une adresse : la personne entière
days = 180                       # l'historique lu, un an par défaut
```

### La sortie JSON (schéma 1)

Un extrait de la carte de Forgust (adresses masquées) :

```json
{
  "schema": 1,
  "commit": "43b5c3e…",
  "blocks": [
    {
      "id": "forgust-db-migrations",
      "name": "crates/forgust-db/migrations",
      "kind": "migrations",
      "role": "database",
      "roots": ["crates/forgust-db/migrations"],
      "manifests": [],
      "parent": "forgust-db",
      "files": 23,
      "languages": [{ "name": "SQL", "files": 23 }],
      "people": [
        { "name": "d3vyce", "email": "…", "commits": 13, "last": "2026-11-21" },
        { "name": "BlaalV8", "email": "…", "commits": 2, "last": "2026-11-18" }
      ],
      "bus_factor": 1,
      "source": "detected"
    }
  ],
  "links": [
    { "from": "forgust-server", "to": "forgust-db", "kind": "uses", "certainty": "declared", "via": "crates/forgust-server/Cargo.toml" },
    { "from": "forgust", "to": "mail", "kind": "connects", "certainty": "inferred", "via": "compose.yml" }
  ],
  "unassigned": { "files": 138, "sample": [".cargo/config.toml", "…"] }
}
```

- Les champs vides (`jobs`, `owners`, `people`, `warnings`…) sont omis. `warnings` liste ce qui n'a pas pu être lu, par exemple un manifeste invalide, laissé de côté.
- `contracts` liste les contrats et leurs lecteurs (`{ "path": "web/openapi.json", "kind": "openapi", "readers": ["forgust-web"], "operations": 435, "schemas": 474 }`), sans leurs éléments : ils ne servent qu'à comparer deux commits, au moment de faire la carte.
- `schema` augmente quand un champ change de sens ou disparaît ; un nouveau champ optionnel le garde.
- La bibliothèque donne aussi `block_of(chemin)`, le bloc d'un fichier : c'est la base de l'impact sur les MR.

### Premier essai : Forgust (2026-11-21)

`assay map ../forgust` prend 0,1 s et trouve 19 blocs : les 7 crates, l'app web et son outil de génération d'API, le schéma de `forgust-db`, les 2 images, les 6 services de compose et la CI. Les 14 liens trouvés sont tous justes :
- `forgust-server` utilise `forgust-db`, `forgust-storage`, `forgust-ci-config` et `forgust-reviewer` ;
- l'image construit `forgust-server` et `forgust-web`, celle du reviewer construit `forgust-reviewer` ;
- le service `forgust` lance l'image, dépend de `db` et `s3`, et joint `mail` (lien supposé, à cause de `smtp://mail:1025`).

Il reste 138 fichiers hors bloc : ceux de la racine, `.github` hors workflows, et les fixtures de `ci-conformance`.

Le bus factor de Forgust vaut 1 sur presque tous les blocs : Bilal et BlaalV8 sont deux identités git sans rien en commun. Avec un `.mailmap` qui les réunit (essayé), il passe à 2 sur `forgust-server`, `forgust-web` et `forgust-db`.

Le 2026-11-23, sur la version 0.7.0 : 22 blocs et 17 liens en 0,06 s. Les nouveaux venus sont `forgust-assay` et son image, celle du reviewer, et les services `assay`, `hooks` et `runner` de compose. Le `.mailmap` est en place, et 9 blocs restent connus d'une seule personne. Les 139 fichiers hors bloc sont toujours ceux de la racine et de `.github`.

### Dans Forgust

La page **Smart View** d'un projet, sous Code (`/-/smart_view`), montre la dernière carte de la branche par défaut. Contrairement aux autres outils intégrés (revue IA, scanners), ce n'est pas un job de CI : le serveur fait la carte lui-même, sans runner.
- un Maintainer l'active dans les réglages du projet (Settings > Automation > Smart View) ; elle est désactivée par défaut. Un administrateur règle le temps et la mémoire que peut prendre une carte (Admin > Smart View, ou `[smart_view]` dans le fichier de configuration) et peut la désactiver pour toute l'instance ;
- une fois activée, chaque nouveau commit de la branche par défaut et de chaque merge request ouverte est mis dans la file `smart-view` (job `map_commit`) : une carte à la fois sur l'instance. Le job fait une copie de travail du commit qui emprunte les objets du repo (`git clone --shared`, sans config, hooks, LFS ni sous-modules du repo), puis lance le binaire du serveur (`forgust smart-view-map`) dans un processus à lui : sans l'environnement du serveur, limité en mémoire, arrêté avec tout ce qu'il a lancé passé le temps réglé. Un plantage, un dépassement de pile ou de mémoire n'arrête que ce processus ;
- le serveur lit ce que le processus écrit, vérifie que c'est bien la carte du commit demandé et la garde ;
- **une seule carte est gardée** par branche par défaut et par merge request ouverte : une carte prête remplace les plus anciennes ; un push sur un commit pas encore cartographié abandonne sa carte ; les cartes d'une merge request mergée ou fermée, d'une branche qui n'est plus la branche par défaut ou d'un projet qui a désactivé la Smart View sont supprimées (au plus une minute après) ;
- tant qu'un commit plus récent est en cours, la page montre la carte précédente et le dit ; si la carte ne peut pas être faite, elle garde la dernière et affiche pourquoi ;
- le bloc d'un fichier (dans le navigateur de code) se lit dans la carte de la branche par défaut ; les blocs que touche une merge request se lisent dans la carte de sa tête, ou dans celle de la branche par défaut tant qu'elle n'est pas prête ;
- les comptes des personnes et les relecteurs de chaque bloc sont ajoutés par le serveur à la lecture (ils changent sans push), et gardés un quart d'heure ;
- les personnes sont reliées à leur compte par leur adresse vérifiée, et leurs adresses ne quittent pas le serveur ;
- chaque bloc montre comment ses jobs se sont passés la dernière fois, et un job cassé allume le bloc. Chaque workflow a son pipeline, et un job ne tourne que si ses `paths` changent : chaque job est donc lu dans le pipeline le plus récent du commit qui l'a, sinon dans le plus récent de sa branche avant lui où il est allé au bout. Un job cassé allume ainsi son bloc tant qu'il n'est pas repassé, même si les commits suivants n'y touchent pas ;
- les racines, manifestes, fichiers qui disent un lien, comptes et jobs sont des liens ; un `assay.toml` illisible s'affiche en haut de la page avec son erreur ;
- sur téléphone, les blocs forment une liste : un graphe y serait surtout hors de l'écran ;
- un champ « Find a block » cherche un bloc par son nom, ce à quoi il sert, son dossier ou ce qu'il est : les blocs trouvés restent allumés, Entrée choisit le suivant et l'amène à l'écran (sur téléphone, la liste ne garde qu'eux) ;
- le panneau d'un bloc dit ce qu'un changement atteint (« If it changes ») : tout ce qui en dépend, directement ou par d'autres, avec leurs personnes et leurs jobs ; « Light them up » allume la chaîne sur la carte et la cadre ;
- il montre aussi les jobs du bloc, rangés par pipeline, chacun avec sa durée et un lien vers son log ; sous eux, le pipeline, son workflow, et « of an earlier commit » quand il n'est pas celui du commit montré. Un job qui n'a pas tourné sur la branche est dit tel (« not run on this branch »), comme ceux d'une autre forge (`.github/workflows`), qui ne tournent pas ici. Un bloc dont un job a cassé met en attente ceux qui en dépendent, marqués d'un sablier ;
- il dit ce que la CI sait déjà du bloc, par les fichiers que nomment ses rapports, sans rien à écrire. D'abord la part de ses lignes que les tests couvrent (« 72.5 % of its lines covered »), d'après les rapports de couverture Cobertura ou JaCoCo du dernier pipeline qui nomme ses fichiers : un du commit d'abord, sinon le plus récent de sa branche avant lui. Un bloc dont les tests ne tournent que si ses fichiers changent (les `paths:` de leur job) garde ainsi la couverture de leur dernier passage ; une ligne que deux jobs rapportent compte une fois. Puis comment ses tests se sont passés (« 2 of 214 tests failing », ou « 214 tests passing »), dans combien de jobs, et les cinq premiers échecs, chacun s'ouvrant sur son message et sa sortie ; ils viennent des rapports JUnit du dernier pipeline qui a des tests dans ses fichiers, choisi de la même façon. Un test est dans le bloc du fichier où il est écrit, lu dans ce que le rapport écrit déjà : le binaire d'un crate pour cargo-nextest (le dossier du `Cargo.toml` de ce nom), le module pour pytest (`tests.test_cart` est `tests/test_cart.py`, celui qui lance un test hérité), le paquet d'un test Go par son chemin d'import et le `go.mod` de son module, sinon un chemin écrit comme tel (l'attribut `file`, celui de sa suite, ou un nom qui est un chemin, comme ceux de vitest et Playwright). Un nom ne désigne un fichier que si un seul fichier du commit finit par lui ; sinon, celui que tient le dossier où le job écrit son rapport, ou un de ses parents. Un test qui ne dit pas son fichier n'est dans aucun bloc, et les notes sous la carte comptent ceux du dernier pipeline. Ensuite, pour les Developers et au-dessus (comme l'onglet Sécurité), les failles encore ouvertes de la branche par défaut dans ses fichiers : la plus grave d'abord, trois au plus, chacune s'ouvrant dans l'onglet Sécurité. Une faille de dépendance va au bloc de son lockfile, quand il est dans un bloc. Ce que les rapports nomment hors de tout bloc, ou sans fichier du dépôt comme une faille d'image, est compté sous la carte. Sans rapport ni analyse, rien ne change. La merge request n'en dit rien de plus : elle compare déjà les tests, la couverture et les failles à sa branche cible ;
- une merge request montre les blocs qu'elle touche, leurs personnes à contacter, et propose en un clic leurs référents comme relecteurs : les propriétaires déclarés, puis ceux qui relisent le bloc, puis ceux qui le changent, sauf son auteur, ses relecteurs et qui n'a pas le rôle Reporter. La Smart View de la MR (`?mr=`) allume ces blocs, et à la demande ce qui en dépend ;
- les pages d'un fichier ou d'un dossier disent le bloc où il est et à qui demander, un lien vers son panneau (pour un commit de l'historique, la carte de la branche par défaut sert : une carte par commit parcouru coûterait trop) ;
- ceux qui ont relu les MR fusionnées dans les jours d'historique (approbation, revue ou commentaire, pas leur auteur ni un bot, ni une note interne) comptent parmi les personnes à contacter : « 3 commits · 2 reviews ». `[people] exclude` les retire aussi, par une adresse à eux ou par un nom ou une adresse de leurs commits ;
- qui peut committer corrige la carte depuis le panneau : « Rename or describe », « Merge into… », « Not a block », « I know it », et « Leave me out » sur sa propre ligne. Chacun ouvre l'éditeur sur `assay.toml` (ou un nouveau) avec la correction écrite, à relire avant de la committer ici ou dans une MR ; seules les lignes concernées changent ;
- à l'ouverture, aucun bloc n'est caché sous les boutons de zoom ni sous la mini-carte : le graphe se décale, ou le cadre grandit ;
- la carte de la branche par défaut lit aussi l'histoire (`report::Asked::history`) : ce que chaque commit a changé à la carte, après le dernier commit lu. Le serveur la garde à part des cartes. Une carte qui relit tout (la branche a été réécrite, ou c'en est une autre) remplace ce qui était gardé, et la Smart View désactivée l'oublie ;
- chaque lien dit depuis quand il est là (« since !12 », ou le commit), et le panneau d'un bloc a une partie « History » : les commits qui l'ont changé, lui ou ses liens, en mots, avec leur MR, leur auteur et leur date ;
- « History », dans la barre (« 24 changes since Jun 2026 », dit son infobulle), ouvre l'histoire de la carte. Une frise en montre les commits : un point chacun, plus gros s'il a plus changé, les cinq plus gros nommés, les releases (tags) en repères. Elle se parcourt à la souris, au clavier ou en lecture (▶), un commit toutes les 1,4 s. Chaque bloc qui a existé garde sa place : ce que le commit apporte apparaît en fondu (vert), ce qu'il retire reste là, estompé et barré (rouge), ce qu'il change (renommé, autre type) est en orange, et la vue va d'elle-même à un changement hors champ. Le commit est dit en mots, avec sa MR, la première phrase de sa description (le « pourquoi ») et son nombre de commentaires. Un revert et ce qu'il défait ne comptent pas ;
- la première fois qu'un navigateur ouvre la Smart View d'un projet, elle en raconte l'histoire (« From 1 block in Jun 2026 to 37 blocks now: 24 changes by 5 people », « Watch it grow » la joue) ; ensuite, « 2 changes since your last visit » dit ce qui a changé depuis, et le marque sur la carte (« New ») ;
- une MR fusionnée garde ses « Map changes » : elles viennent de l'histoire, une fois sa carte supprimée ;
- un import peut activer la Smart View (« Map it in the Smart View », cochée par défaut dans la page d'import) : la première carte lit l'histoire, et chaque changement y est relié à la MR importée qui l'a fait.

### L'essayer

- **Sur la démo** (`deploy/seed.py`) : le monorepo `acme/platform/marketplace` a un peu de tout. Il a des paquets Rust, npm, Python et Go, des images, des services compose et un schéma. Il est déployé par un chart Helm, Kustomize, des rôles Ansible, des modules Terraform et un projet Pulumi. Chaque partie a ses jobs, dont un qui échoue exprès (`worker-test`) pour montrer le sablier. Les tests de l'API, de l'indexeur et du worker déposent un rapport de couverture (préparé d'avance, dans `ci/coverage/`) : leurs panneaux et ceux des deux crates Rust disent la part de leurs lignes couvertes. Eux et ceux de `packages/ui` déposent aussi leurs résultats, comme cargo-nextest, gotestsum, pytest et vitest les écrivent (`ci/junit/`) : chaque bloc dit ses tests, et le worker son échec, `TestRetryBackoff`. La merge request du mail, fusionnée, n'a relancé que les tests du worker : son panneau lit ce pipeline-là, les autres le premier de `main` (« of an earlier commit »). Des analyses de `main`, préparées elles aussi (`ci/security/`), donnent des failles au worker, aux images, au déploiement Kubernetes et au cluster Terraform, et un mot de passe à `compose.yml`, hors des blocs, que comptent les notes sous la carte. Le seed y active la Smart View ; ailleurs, un Maintainer l'active dans Settings > Automation.
- **Avec `deploy/compose.demo.yml`** : le serveur fait les cartes lui-même, sans runner ni image.
- **Hors forge** : `cargo run -p forgust-assay -- view <repo> --open`.

### Pas encore fait

- Les `include:` de `.gitlab-ci.yml` ne sont pas suivis : leurs jobs se rattachent par `assay.toml`.
- Le dernier passage d'un job n'est cherché que dans les 200 derniers pipelines de la branche : plus ancien, il est dit « not run on this branch ».
- Les dépendances internes des projets Python et Go ne sont pas lues : seuls les blocs le sont.
- Les référents ne tiennent pas compte de `git blame` (qui a écrit les lignes actuelles).
- Un service compose n'a pas de personnes, puisqu'il n'a pas de fichiers à lui.
- Ce qui déploie n'est lu qu'en partie, pour ne lire que peu de fichiers :
  - les templates d'un chart ne sont pas lus (ce n'est du YAML qu'une fois rendu par Helm) : ses images viennent de son `values.yaml` ;
  - Kustomize ne lit des manifestes que dans des dossiers aux noms usuels (`base/`, `overlays/`, `k8s/`…) : ailleurs, ses images ne viennent que de son champ `images:` ;
  - Pulumi ne lit les images que dans la configuration de ses stacks, pas dans le code du programme ;
  - le lien `runs` vers une image n'est qu'une supposition par le nom : une image poussée sous un autre nom que son dossier, son paquet ou son service compose n'est pas reliée (`assay.toml` le déclare).
- La couverture d'un bloc vient d'un seul pipeline, le dernier qui nomme ses fichiers : si un job lancé à chaque pipeline (des tests de bout en bout) les nomme aussi, les tests propres au bloc n'y comptent que s'ils ont tourné dans ce pipeline-là.
- Seuls les 50 derniers pipelines qui ont une couverture sont lus (moins si leurs rapports nomment plus de 100 000 fichiers en tout) : un bloc testé pour la dernière fois avant eux n'en montre plus.
- Les failles de dépendances d'un workspace ne vont à aucun bloc : son lockfile (`Cargo.lock`, `package-lock.json`, `pnpm-lock.yaml`…) est à sa racine, hors des blocs. Les rattacher demanderait de savoir quels paquets utilisent la dépendance. La partie « Findings » d'un monorepo montre donc surtout les failles du code (SAST) et les secrets.
- Les tests d'un bloc ne sont que ceux dont le rapport dit le fichier. Restent hors des blocs :
  - Java, Kotlin et Swift : leurs rapports ne nomment qu'une classe, que Forgust ne relie pas encore à son fichier (et assay n'a pas encore de blocs SwiftPM) ;
  - les outils dont la sortie par défaut ne dit pas le fichier : jest (sans `addFileAttribute`), karma, cucumber, Catch2, CTest, meson ;
  - un nom que plusieurs fichiers portent, hors du dossier où le job écrit son rapport ;
  - les rapports lus avant cette version.
  Un rapport garde ses 200 premiers échecs et compte ses tests sur 20 000 noms de fichiers au plus ; comme pour la couverture, seuls les 50 derniers pipelines qui ont des tests sont lus.
  Mesuré le 2026-12-14, avant de le construire, sur les rapports JUnit des projets publics les plus étoilés de gitlab.com qui en déclarent : 20 sur 38 en avaient dans les deux derniers pipelines de leur branche par défaut (53 369 tests). Aucun test dans un mauvais bloc : la définition de chaque test Go et pytest est là où on le place (22 772 et 7 710), et 5 714 des 6 181 tests placés par un chemin ont leur nom dans ce fichier (les autres ont un nom paramétré, de gtest, de PHPUnit ou de Playwright, et leur fichier vient de l'outil). 69 % sont placés ; les autres ne disent pas leur fichier (15 139) ou nomment un fichier absent du commit (1 567). Mais seuls 3 projets ont des tests dans des blocs nommés, dont antora (2 413 tests dans 16 de ses 18 blocs) : la plupart tombent dans le bloc qui couvre tout le dépôt (un seul module, comme gitlab-runner) ou dans du C, du C++ ou du PHP qu'assay ne découpe pas en blocs. Les tests par bloc servent donc là où la Smart View sert le plus : les monorepos de plusieurs paquets.
- Ce que la CI dit d'un bloc s'arrête à sa couverture, ses tests et ses failles, chacun pour sa raison :
  - le code quality (chaque problème a son fichier) et les plans Terraform (des comptes, sans fichier) : Forgust les garde sans les lire, et les lire est une fonction de CI à part entière, avec son encart dans la MR comme sur GitLab ;
  - l'attente par les `needs:` : un bloc attend aujourd'hui ceux dont il dépend sur la carte quand leurs jobs ont échoué ; les `needs:` des jobs diraient quels jobs en attendent vraiment d'autres.

## Priorité 1 — Le socle

À construire en premier, dans cet ordre. Si la détection est mauvaise, tout le reste devient faux : c'est là que l'effort doit aller.

1. Détection des blocs par les manifestes (Dockerfile, docker-compose, Cargo.toml, package.json, migrations…). **Fait** dans assay, ainsi que ce qui déploie : charts Helm, Kubernetes (Kustomize, manifestes), Ansible, Terraform, Pulumi.
2. Fichier de surcharge `assay.toml`. **Fait**.
3. Graphe des flux entre blocs : qui appelle quoi (Web → API → BDD → file de messages). **Fait** pour ce que disent les manifestes et compose ; les appels à l'exécution se déclarent dans `assay.toml`.
4. Référents tirés de l'historique git (git blame plus tard) et des revues, avec un badge bus factor quand une seule personne connaît un bloc. **Fait** pour l'historique, CODEOWNERS, les référents déclarés et les revues des MR fusionnées, que Forgust ajoute.
5. Impact sur les PR : les blocs touchés s'allument et leurs référents sont proposés comme relecteurs. **Fait** dans Forgust : la MR liste ses blocs et propose leurs référents, sa Smart View les allume.
6. Lien job → bloc dans la CI, sans changer son format, avec pipeline et statut par bloc (détail ci-dessous). **Fait** : assay rattache les jobs aux blocs, et la Smart View de Forgust montre pour chacun le dernier passage de ses jobs, leur durée et leur log, et met en attente ce qui dépend d'un bloc cassé.

L'impact sur les PR est la brique qui apporte de la valeur au quotidien, pas seulement à l'onboarding.

**Visualisation du pipeline par bloc** : grâce au lien job → bloc, chaque job sait à quel bloc il appartient. Dans la vue, chaque bloc affiche donc son propre pipeline : étapes, durée, logs du dernier run. Une étape cassée allume le bloc concerné, et les blocs qui en dépendent apparaissent en attente.

## Priorité 2 — Les gains rapides

Peu chers une fois le socle en place, parce qu'ils réutilisent la carte fichiers → blocs et le graphe.

- **Simulation d'impact** : on demande « si je change le schéma de la table `users`, qu'est-ce qui casse ? ». C'est le calcul de l'impact sur les PR, mais sans PR : la vue liste les blocs, tests, référents et repos touchés avant qu'une ligne soit écrite. **Première version faite** : « If it changes » donne la chaîne des blocs qui dépendent d'un bloc, avec leurs personnes et leurs jobs ; il manque les tests et les autres repos.
- **Issues et PR classées par bloc** : chaque issue est rattachée à un ou plusieurs blocs, automatiquement ou à la main. On voit la dette et les bugs ouverts par zone du code.
- **Santé par bloc** : statut CI, couverture de tests, dépendances obsolètes, issues ouvertes. Deux onglets en plus :
  - **Coût** : temps de CI consommé, taille de l'image Docker, temps de build.
  - **Sécurité** : CVE des dépendances, secrets utilisés, surface exposée (ports, routes publiques).
- **Diff de la vue entre deux versions** : comparer l'architecture entre deux releases (bloc ajouté, dépendance apparue, bloc qui a beaucoup grossi). Un changelog d'architecture automatique. **Première version faite**, par merge request et commit par commit (voir « Idées détaillées »).
- **CI générée** : la vue propose la CI de chaque bloc (`cargo build` et `cargo test` pour un bloc Rust, build d'image pour un bloc Docker, install, lint et build pour un bloc Web). Elle arrive en PR pour être relue, et seuls les jobs des blocs touchés par un push sont relancés.
- **Revue adaptée au risque** : chaque PR reçoit un niveau de risque calculé d'après les blocs touchés, la familiarité de l'auteur avec ces blocs, la couverture de tests et les incidents récents. PR risquée : deux relecteurs dont un référent. PR triviale : fusion automatique possible.
- **Page d'accueil du bloc** : les 3 ou 4 fichiers à lire en premier, ce qu'il faut pour le lancer (variables d'environnement, ports, secrets requis, commande de démarrage), et un parcours d'onboarding avec une première « good first issue » et le référent à contacter.
- **Mémoire du bloc** : les décisions et grosses PR qui l'ont façonné, résumées par IA, plus un README et des notes de décision. La forge signale une doc obsolète quand le code a beaucoup changé depuis sa dernière mise à jour. **Première version faite**, sans IA : la partie « History » d'un bloc (voir « La carte qui se souvient »).

## Idées détaillées

Deux idées qui ne coûtent presque rien une fois la carte là, sans rien à configurer. **Faites toutes les deux.** Une troisième, les règles entre blocs, a été faite puis retirée : voir « À repousser loin ». Puis une plus ambitieuse, pour donner envie de migrer : la carte qui se souvient. **Faite** aussi.

### Ce que la merge request change à la carte

Comparer la carte de la tête d'une MR à celle de la branche par défaut, et dire en tête de la MR ce qui change dans l'architecture :
- un bloc apparaît ou disparaît (« ajoute le bloc `billing` ») ;
- un lien apparaît ou disparaît (« `storefront` utilise maintenant `market-store` ») ;
- un bloc change de rôle ou de type (une bibliothèque qui devient un binaire).

Les deux cartes existent déjà : c'est une différence d'ensembles d'identifiants et de triplets `(from, to, kind)`, sans rien relancer. Ce qui ne change que des fichiers à l'intérieur des blocs ne dit rien : la section n'apparaît que si l'architecture bouge. C'est le relecteur qui en profite : un nouveau lien entre deux parties est souvent ce qui mérite le plus de questions dans une revue.

**Fait** : `GET /merge_requests/{iid}/blocks` donne `changes`, et la MR l'affiche sous ses blocs (« Map changes »). Un changement n'est compté à la MR que si un fichier qu'elle change le dit : le manifeste du bloc, le fichier où le lien est lu (`via`), ou `assay.toml`. Ce que la branche par défaut a changé depuis que la MR l'a quittée n'apparaît donc pas à l'envers. Il n'y a rien tant que la tête de la MR n'a pas sa carte.

### Les contrats déjà dans des fichiers

Beaucoup de contrats sont déjà des fichiers du dépôt : une description OpenAPI, des `.proto`, un schéma GraphQL, des migrations SQL. Sans rien configurer, assay les lit comme il lit les manifestes, et une MR qui en change un dit ce qu'elle change au contrat, et qui le lit.

**Fait pour OpenAPI** : un fichier dont le nom porte `openapi` ou `swagger` (JSON ou YAML), confirmé par son texte, est un contrat. Ses éléments sont ses opérations (méthode et chemin), ses schémas, leurs champs et les valeurs de leurs enums ; les descriptions, les exemples et la version de l'API n'en sont pas, ni pour l'instant le type d'un champ. Ses lecteurs sont les blocs dont un manifeste le cite : le script `gen:api` de `web/package.json` lance `openapi-typescript openapi.json`, donc `forgust-web` lit `web/openapi.json`. La CI et les commentaires ne comptent pas, et le contrat n'est rattaché de force à aucun bloc. Ses fichiers sont lus là où assay lit le clone lui-même (le job, l'histoire), pas parmi ce que `reads()` choisit pour la forge : la carte Install n'a pas à les lire.

La carte d'une MR compare ses contrats à ceux de sa base (`report::Asked::base`, que le serveur calcule comme pour le diff de la MR) : seul ce qu'elle change compte, pas ce que la branche cible a changé depuis. « Map changes » le dit après les blocs et les liens qu'elle change, par exemple « Changes the API `web/openapi.json`: adds `GET /api/v1/projects/{id}/code_nav/definitions` and 3 schemas · read by forgust-web » pour #172. La Smart View de la MR allume aussi les lecteurs, puis, sur demande, ce qui dépend d'eux. L'histoire garde ces changements pour les MR fusionnées, mais la frise n'en montre pas : la carte ne dessine pas les contrats. Une fusion qui ne change que des contrats est racontée par elle-même, sans refaire la carte de chaque commit de sa branche, et chaque version d'une description n'est lue qu'une fois : sur l'histoire entière de Forgust (182 commits, 60 versions de `web/openapi.json`), l'histoire passe de 0,37 s à 0,97 s. Sur Forgust, les cinq PR de la 0.12 qui ont changé `web/openapi.json` (#144, #149, #151, #172, #173), et #145 depuis, donnent ce qu'elles y ont changé, et le commit de la release rien.

**Fait pour les `.proto` et GraphQL** : un `.proto` est un contrat, et un `.graphql` (ou `.graphqls`, `.gql`) aussi s'il déclare des types ; un fichier de requêtes d'un client n'en est pas un, et rien n'en est dit, même s'il ne se lit pas. Deux crates les lisent, protox-parse et apollo-parser (MIT ou Apache-2.0), derrière la feature `contracts` que la commande active : le serveur, qui prend la bibliothèque sans elle, n'en compile aucune. Leurs éléments sont ceux d'OpenAPI : les opérations (`rpc Payments.Charge`, `query orders`), les types (messages et enums d'un `.proto`, un imbriqué par son nom pointé ; types d'un schéma GraphQL, ses racines exceptées), leurs champs et les valeurs des enums. Un champ ou une valeur d'un `.proto` porte son numéro (`amount = 2`), que le fil transporte : un champ renuméroté est un retrait et un ajout. Un message retiré emporte ses champs et les types qu'il contient. Les lecteurs se trouvent comme pour OpenAPI, et aussi par la configuration d'un générateur : le `build.rs` qui compile un `.proto` (tonic, prost), le `codegen.yml` ou le `.graphqlrc` qui nomme un schéma, ceux de genqlient, Apollo, Relay. buf nomme un dossier, gqlgen un motif, et un script ou un fichier source n'est pas lu : un `.proto` n'a donc souvent pas de lecteur.

Vérifié sur trois dépôts publics, 600 commits chacun. saleor/saleor : les 117 versions de son schéma GraphQL (1 Mo) sont lues, 75 changements sont dits, et les 42 commits qui le touchent sans rien dire n'y changent que des descriptions, des directives, des arguments, le type d'un champ (5 fois, surtout s'il peut être nul) ou l'ordre des valeurs. temporalio/api : les 1 294 versions de ses `.proto` (148 fichiers au fil de l'histoire, 72 aujourd'hui) sont lues, une seule sans rien à comparer ; 171 changements touchent plus que des commentaires sans rien dire, et une lecture indépendante n'y voit changer aucun nom ni numéro (des options, des imports, des types) ; elle voit aussi 733 des 751 changements dits, les 18 autres gardant leur nom et leur numéro dans un autre message du fichier, ce qu'une lecture à plat ne distingue pas. GoogleCloudPlatform/microservices-demo : ses 8 `.proto` (le `demo.proto` partagé et ses copies) n'ont changé qu'une fois, une option. Seul saleor y a un lecteur, `saleor-python`, le bloc qui sert le schéma : son `pyproject.toml` l'imprime dans ce fichier et le nomme, et un bloc qui écrit un contrat compte parmi ses lecteurs, comme pour OpenAPI. temporalio/api n'a que des définitions, et microservices-demo lit les siens par des scripts `genproto.sh` et un `.csproj`. Ailleurs, la configuration d'un générateur donne des lecteurs : les `build.rs` de vectordotdev/vector (`event.proto` est lu par les quatre crates qui le nomment), le `relay.config.js` d'artsy/force, le `genqlient.yaml` de l'exemple de Khan/genqlient, et dans une copie de saleor/saleor-dashboard ses `codegen-*.ts`, son `graphql.config.ts` et son `apollo.config.js` (dans le dépôt, son application n'est dans aucun bloc : son `pnpm-workspace.yaml` ne liste que `.`, l'application elle-même, et assay prend tout fichier de ce nom pour la racine d'un ensemble de paquets, un défaut plus ancien corrigé à part). L'histoire coûte plus, chaque version d'un gros schéma étant lue une fois : 3,1 s → 9,2 s sur saleor, 7,3 s → 11,2 s sur temporalio/api ; le binaire de l'image grandit de 460 Ko (4,47 → 4,94 Mo, musl). Une histoire fait aussi plus de cartes, chaque commit qui touche un `.proto`, un `.graphql` (les requêtes d'un client aussi) ou la configuration d'un générateur en demandant une : 331 → 528 pour 600 commits sur temporalio/api, 295 → 344 sur saleor, 342 sur microservices-demo ; la première histoire d'un gros dépôt, 2 000 cartes au plus, remonte donc moins loin. Sur 3 600 `.proto` (ceux de temporalio/api copiés dans 50 crates), le rapport d'une MR prend 2,8 s, sa carte et celle de sa base : chercher les lecteurs de chaque contrat parmi tous les fichiers lus le menait à 18,6 s, et chaque carte d'une histoire avec.

**Fait pour les migrations SQL** : un dossier `migrations` (ou `db/migrate`, ou `db/migration` de Flyway) était déjà un bloc, dans le paquet qui le lance ; ses migrations SQL montantes sont maintenant lues, sans rien configurer. Une migration est un `.sql` dont le nom ou le dossier commence par sa version (`0001_init.sql`, `V2__users.sql`, `2024-01-01-000000_users/up.sql`), ni une descendante (`down.sql`, `0001_init.down.sql`, `U2__users.sql`, `0001.undo.sql` de postgrator, `0001.init.rollback.sql` de yoyo ; la partie descendante des fichiers de goose, dbmate, sql-migrate, node-pg-migrate et tern) ni une répétable de Flyway (`R__`) ; elles se lisent dans l'ordre de leur version. Une MR dit ce que celles qu'elle ajoute font à la base, en net et pas fichier par fichier : une table qu'elle crée puis change est créée, un renommage défait n'est rien, une colonne retirée puis remise est changée, une table recréée sous son nom (ce que fait Prisma) est recréée. Ce qui retire ou change ce qui existait vient d'abord, nommé : une table, une vue ou une colonne supprimée ou renommée, une table passée dans un autre schéma (`SET SCHEMA`, dite renommée), le type d'une colonne, une colonne rendue obligatoire, la valeur d'un enum renommée, des lignes supprimées. Ce qui s'ajoute est nommé, ou compté par sorte. Les index, les contraintes, les droits, les commentaires, les séquences et les fonctions ne changent ni une table ni une colonne : rien n'en est dit. Ce qu'assay ne lit pas est compté, jamais tu (« 1 statement not read ») : un bloc `DO`, un `CALL`, un `EXECUTE`, un `SELECT` qui appelle une fonction autre qu'un calcul (`count`, `now`, `setval`…), un `DROP TYPE … CASCADE`, qui emporte des colonnes sans les nommer, une vue renommée ou passée dans un autre schéma, un schéma renommé. Les lignes `GO` de SQL Server terminent une instruction écrite sans point-virgule ; un antislash échappe une apostrophe comme le lit MySQL, sauf si les chaînes du fichier ne se ferment qu'avec des antislashs simples, comme les lisent Postgres et SQLite. Une migration enregistrée en UTF-16 (ce que font les outils de SQL Server), avec une marque d'ordre des octets ou en Latin-1 est lue quand même ; un lien vers une migration n'est pas suivi, comme git le garde, et compte pour une instruction non lue. Pour #149 : « Changes the database in `crates/forgust-db/migrations`: creates 5 tables and adds the column instance_settings.install_card_enabled · run by forgust-db » ; `install_visibility`, créée puis changée dans la même MR, est l'une des cinq. Une MR qui modifie ou retire une migration déjà là le dit sur une ligne à part, que la limite de huit lignes ne coupe pas : une base qui l'a jouée ne la rejoue pas. Une migration renommée dans son dossier en gardant sa version (`0002_users.sql` en `0002_people.sql`) est une migration déjà là, modifiée : sqlx et goose la connaissent par sa version, Flyway aussi par sa description ; pas quand sql-migrate ou node-pg-migrate la lancent (leurs marques le disent), qui la connaissent par son nom entier. Personne ne « lit » une table ici : la ligne dit qui lance les migrations, le paquet qui tient le dossier, et la Smart View de la MR allume déjà le bloc des migrations, qu'elle change. Dans le rapport, les migrations ont leur champ (`base.migrations`, et dans l'histoire), pas une sorte de contrat : un serveur plus ancien les ignore sans perdre le reste. L'histoire les garde pour les MR fusionnées, et une fusion qui n'apporte que des migrations est racontée par elle-même, comme pour les contrats.

Vérifié sur Forgust et trois dépôts publics, en rejouant un à un les commits de leur branche principale qui touchent leurs migrations : Forgust (41 commits), LemmyNet/lemmy (337, Diesel), calcom/cal.com (132, Prisma), mattermost/mattermost (69, ses migrations Postgres). Ce qu'assay en dit a été comparé à une lecture indépendante, un prototype en Python : chaque différence s'explique, en faveur d'assay (une vue recréée, un `WITH` lu, des renommages de types en chaîne, une table temporaire tue). Aucune instruction tue ne cache une suppression, un renommage ou des lignes effacées : seuls des index, des contraintes, des `DROP DEFAULT` ou `DROP NOT NULL` et un `DROP TYPE` sans `CASCADE` le sont. Restent non lues : 1 instruction de Forgust (le `SELECT` qui rattache les auteurs importés), 8 de lemmy (6 `DO`, un `DROP TYPE … CASCADE`, un `DROP SCHEMA … CASCADE`), 8 de cal.com (des `DO`), 68 de mattermost (67 `DO`, un `CALL`). Retirent ou changent ce qui existait : 2 des 38 commits dits pour Forgust, 9 sur 112 pour cal.com, 6 sur 58 pour mattermost, 91 sur 274 pour lemmy, qui renomme et retype beaucoup. Modifient une migration déjà là : 46 commits de lemmy, 3 de cal.com, 6 de mattermost, aucun de Forgust ; chaque fois, ce que fait la migration change, ce n'est pas qu'un reformatage. Une migration se reconnaît au nom qui porte sa version, celui de son fichier ou sinon de son dossier (Diesel, Prisma) : déplacée avec ce nom et son texte, elle est la même ; renumérotée, ou son dossier renommé, elle compte comme retirée et ajoutée, puisque l'outil qui les lance la connaît par ce nom. C'est ce que disent un renumérotage de lemmy et le « Rename migration file » de cal.com : le seul nom du fichier (`up.sql`, `migration.sql`) les aurait pris pour des déplacements, sans rien en dire. L'histoire coûte un peu plus : 1,37 → 1,49 s pour Forgust, 8,8 → 10,3 s pour l'histoire entière de lemmy (5 926 commits), surtout pour lire ses migrations.

Pas encore : une description en plusieurs fichiers (un `$ref` vers un autre fichier) ; le type d'un champ, ceux de la requête et de la réponse d'un rpc ; le package d'un `.proto`, et ceux écrits dans une édition (`edition = "2023"`, que protox-parse ne lit pas encore) ; un dossier, un motif ou un script comme lecteur ; les migrations qui ne sont pas du SQL (Django, Rails, Alembic, Laravel), les blocs `DO` ; le code qui lit une table.

### Le savoir à partager

Une vue « à partager » liste les blocs connus d'une seule personne (bus factor 1, au moins cinq commits) pour lesquels aucune *autre* personne n'est déclarée : un CODEOWNERS qui nomme la même personne laisse le savoir dans une seule tête. Ils sont triés par ce qui en dépend : un bloc dont dix autres dépendent passe avant une page de doc. Chaque ligne propose « I know it » (se déclarer référent) ou d'ouvrir une issue « Share what we know of <bloc> » qui nomme la personne. Elle reste présentée comme une liste de choses à transmettre, jamais comme un classement des personnes.

**Fait** : le compte « N blocks known by one person » en haut de la Smart View ouvre cette liste (`?share=1`). Le formulaire de nouvelle issue accepte désormais `?title=` et `?description=`, que la ligne remplit.

### La carte qui se souvient

Chaque bloc et chaque lien sait quel commit l'a fait, quand, qui, et par quelle merge request. Un projet importé de GitHub ou GitLab voit son historique relu : ses propres PR racontent comment son architecture s'est construite. Aucune forge ne le montre, faute de carte : c'est un argument pour migrer, l'historique vaut plus ici que là-bas.

Elle a d'abord été essayée hors du produit, sur l'historique de Forgust (trop court : 12 jours) puis sur celui d'un monorepo public de sept ans (3 592 commits). Seuls 54 commits y changent la carte, et ses plus gros chapitres sont ses vrais tournants. L'essai a donné les règles suivies :
- assay rejoue la branche par les premiers parents, sans copie de travail, et ne cartographie que les commits qui ajoutent ou retirent des fichiers, ou changent un fichier qu'il lit : 41 % des commits, sans rien manquer ;
- un bloc retrouvé sous un autre identifiant dans le même manifeste (un service : la même image) est renommé, pas retiré puis ajouté, et ses liens le suivent ;
- le rôle est une supposition qui change avec l'outillage : ses changements ne sont pas racontés, ceux du type si (une crate Rust réécrite en Go) ;
- ce qu'apporte un merge est raconté par le commit de sa branche qui l'a fait, pour qu'un merge de release ne porte pas tout le travail qu'il apporte ;
- un commit est relié à sa MR par le SHA de sa fusion, jamais par le « (#N) » de son message, qui peut venir d'un autre dépôt ;
- un revert et ce qu'il défait ne comptent pas ;
- les dossiers `examples/` sont exclus de toute carte : un exemple n'est pas une partie du code.

**Fait** : `assay history`, et `report::Asked::history` avec `since`. La carte de la branche par défaut lit l'histoire après le dernier commit lu ; la première fois, toute, sur au plus 2 000 commits qui peuvent changer la carte. `GET /repository/map/history` la donne chapitre par chapitre, avec l'auteur, sa MR et le début de sa description. La Smart View dit depuis quand chaque lien est là et raconte l'histoire de chaque bloc. Elle montre la carte telle qu'elle était, sur une frise, commit après commit ou en lecture, chaque bloc à la même place. Elle raconte l'histoire à la première visite (et donc après un import qui l'active), puis dit ce qui a changé depuis la dernière. Le détail est sous « Dans Forgust ».

Pas encore fait : les commits d'une MR fusionnée en fast-forward. Seul le dernier, celui de la fusion, est relié à elle.

### L'essayer sur la démo

Le seed ouvre sur le monorepo une MR où le storefront lit le stock avec un nouveau paquet `@acme/db-client` (« Show the stock on the product page ») : elle montre le bloc ajouté et le nouveau lien, celui qu'un relecteur refuserait. La vue « To share » montre le worker, que Frank est seul à connaître. La barre dit « N changes since … » : l'histoire de la carte, depuis le premier paquet, qu'on peut jouer (« Watch it grow » à la première visite). Le lien du worker au serveur de mail dit « since !N », la MR de Frank fusionnée par Alice (« Mail the customer once an order ships ») : son chapitre en donne le pourquoi, et la MR garde ses « Map changes ».

## Priorité 3 — Les gros paris

Forte valeur, mais coûteux ou dépendants d'autres briques : à lancer une fois le socle solide.

- **Contrats entre blocs** : les interfaces (schéma d'API, schéma de BDD, événements) sont détectées et versionnées. Une PR qui casse un contrat montre les consommateurs touchés, même dans d'autres repos de l'org, et ouvre les PR d'adaptation chez eux. Énorme valeur, mais détecter les schémas dans tous les langages est difficile. Premier pas fait : les contrats qui sont déjà des fichiers, OpenAPI, `.proto`, GraphQL et migrations SQL (voir « Les contrats déjà dans des fichiers »).
- **Relier le code à la prod** : chaque bloc affiche ce qui se passe réellement en production (erreurs, latence, logs), et même les lignes de code les plus exécutées. À faire via un outil de logs, qui fournirait les logs filtrés par bloc : presque un projet à part.
- **Agent IA par bloc** : il connaît le code, l'historique, les décisions et les règles du bloc. Il relit les PR qui le touchent, répond aux questions dans un chat limité au bloc et signale les écarts. Pour un changement multi-blocs, les agents concernés comparent leurs contraintes avant la revue humaine. La revue IA générique devient banale : la différence viendra du contexte par bloc, fourni par le socle.
- **Blocs partagés entre repos** : un bloc peut être une lib utilisée par d'autres repos de l'org. La vue montre qui en dépend ailleurs.
- **Mode incident** : pendant une panne, on sélectionne le bloc en cause, et la vue montre le dernier déploiement, les PR récentes, les référents disponibles et les blocs impactés en aval. Dépend du lien avec la prod.
- **Environnements par bloc** : un bouton « lancer ce bloc » démarre un environnement éphémère avec juste ce bloc et ses dépendances (BDD seedée, API mockée). Toute une infra à construire, lourde pour une petite équipe.

## À repousser loin

- **Une couche déposée par un job, dans un format à nous** : un job écrirait un JSON rattaché à des blocs (un plan Terraform, un graphe d'injection de dépendances…), que la Smart View afficherait et comparerait dans la MR. Ce serait faire de la Smart View un cadre à remplir, comme Projections, ce qu'on a écarté : il faudrait écrire ce job et apprendre le format, et ses noms de blocs casseraient au premier renommage, comme les règles. La Smart View lit plutôt ce que les jobs déposent déjà, dans les formats de leurs outils, et le rattache au bloc des fichiers que le rapport nomme (« Dans Forgust ») : la couverture et les failles, puis les tests, faits le 2026-12-14. Relevé du 2026-12-13 sur la CI de 63 projets publics parmi les plus étoilés de gitlab.com, dont 12 de GitLab lui-même (entre parenthèses, les 51 autres) : une couverture par fichier dans 10 (5), des rapports ou modèles de sécurité dans 17 (9), des tests JUnit dans 20 (13), du code quality dans 12 (9), un plan Terraform dans aucun. Ce qui en reste est dans « Pas encore fait ».
- **Règles entre blocs** : déclarer dans `assay.toml` ce qu'un bloc ne doit pas utiliser (« les apps passent par l'API »), et le signaler dans la carte et la MR. Une première version a été faite puis retirée (2026-11-24). C'était la seule partie d'`assay.toml` à écrire à la main, dans un petit langage : identifiants qu'assay génère, motifs, `role:`, `kind:`. Une règle ne visait plus rien, sans le dire, dès qu'un paquet était renommé, et les liens seulement devinés lui échappaient. « Ce que la merge request change à la carte » en donne l'essentiel sans rien configurer : le relecteur lit le nouveau lien et peut le refuser. Les gros monorepos qui en ont besoin ont déjà mieux, au niveau des imports (Nx, dependency-cruiser, ArchUnit, import-linter).
- **Édition inverse** : on ajoute un bloc « worker » sur la vue et on le relie à la file de messages ; la forge génère une PR avec le dossier, le `Dockerfile`, la CI et l'entrée dans `blocks.toml`. Géniale en démo, mais peu utilisée au quotidien, et les templates par stack coûtent cher à maintenir.
