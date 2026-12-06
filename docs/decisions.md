# Decisions

## 2026-12-07 — Repo layout: two private repos, engine is not a branch, submodule or dependency
Kairos Code lives in `nihilistau/kairos-code` (private) and the engine work in `nihilistau/kairos-code-engine`
(private). `kairos-engine` and `Kairos` on GitHub are one-way exports of the private `shannon-prime-kairos`
(`tools/kairos_export.py`), and the exporter wipes its target on every cut, so a branch there would be erased and
would also land in public clones. Kairos Code reaches the engine only over HTTP (sp-daemon), like llama-server, so a
submodule would make every clone and CI run fetch a CUDA tree it never builds, and a Cargo dependency has nothing to
link. GitHub can't fork a repo into the account that owns it, so the engine "fork" is a new repo. Both start private
because profiles name local drive paths; scrub and flip later if wanted. The `kc eval` results should record the
engine commit when the engine is the backend, which gives the version pinning a submodule would have.

## 2026-12-07 — Engine fork point and merge policy
Fork point: kairos-engine `bbdbad619cf3ed5181c6147d7c71f22ef99b5508` (export of shannon-prime-kairos@11808c3).
- Upstream in: `git fetch upstream && git merge upstream/main` in kairos-code-engine. Export commits are ordinary
  commits, so merges stay clean.
- Wins out: `git format-patch` in kairos-code-engine, then `git am --directory=engine` in shannon-prime-kairos. The
  next export carries them to kairos-engine, and the following upstream merge is a no-op for those files.
- Never commit to kairos-engine directly; the exporter overwrites it.
