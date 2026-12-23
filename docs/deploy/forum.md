# Forum categories

Categories are managed in the web UI at `/forum/admin` (admin only; SPEC
section 26.12). The command line below also works, for seeding the tree
before the first start. Run it with the server stopped. A slug is unique in the whole tree: adding a slug that already
exists is refused.

    ovms-server-x forum category add --config <file> --slug <s> --name <n> \
        [--description <d>] [--parent <slug>] [--position <n>]

    ovms-server-x forum category list --config <file>

`--parent` names the parent category by its slug. `--position` is the order
among the siblings, ascending, and defaults to 0. `list` prints one category
per line: the id, the slug, the parent id (or `-` at the top) and the name.
