# Octavo corpus

The corpus is 783 documents that Octavo is tested against: 318 hand-written fixtures and 465 documents from Quarto's own test suite. Each one states what Octavo should do with it, and the runner checks that outcome at every level and, with `--browser`, that the optimized page renders the same as the original in Chromium, Firefox or WebKit.

| Source | Documents | Purpose |
|---|---|---|
| Hand-written fixtures | 318 | Realistic output, scale, and inputs built to break the optimizer |
| Quarto's test documents | 465 (357 pages, 86 slide decks, 22 dashboards) | Real output across Quarto's formats and features |

The hand-written fixtures fall into eleven categories: `quarto` (58), `css` (49), `parsing` (48), `libraries` (40), `images` (37), `scale` (26), `fonts` (18), `javascript` (18), `script-tags` (16), `modules` (6) and `validation` (2).

Nothing large is committed. Fixtures are small modules that build their text deterministically, and `manifest.json` records each one's size and SHA-256 so any change to the generated text is visible. Quarto's documents are rendered on demand from a pinned release.

## Tiers

Every document belongs to a tier. `subset` is a small sample that covers every category and format. `full` is the rest.

| Tier | Hand-written | Quarto | Runs |
|---|---|---|---|
| `subset` | 59 | 12 | On every pull request |
| `full` | 259 | 453 | On pushes to main, one run at a time with only the newest push waiting, split across 10 shards per engine in CI; a release tag requires that run to have passed on its commit |

`subset` is chosen for difficulty first and diversity second. `hardest.json` pins the documents that must always be in the subset tier because they exposed bugs, including the hand-written seed fixtures that assert the corpus's earliest known failures. A test fails if a pinned id is missing from `selection.json` or is not in the subset tier.

For the rest, `selectSubset` scores every document for hardness and fills about 60 percent of each format quota with the highest hardness per estimated cost. Cost is document size plus 64 bytes per element plus twice the script size, capped at 4,000,000 so one huge page cannot take a whole shard. The remaining slots use the existing farthest-point diversity pick, so every format stratum and group still has a chance. Ties break on the document id, which makes the result independent of input order.

The hardness score is one table named `HARDNESS_WEIGHTS` in `hardness.mjs`. Each row is a measure read from `featuresOf` and a reference value at which the measure counts fully: interactive elements, scripts and their size, inline event handlers, images and their size, data URLs, fonts and font faces, inline SVG, animations and keyframes, media queries, custom properties, nesting depth, widget runtimes such as reveal.js, document size and CSS rules. The score is the weighted sum, with every measure saturating at its reference.

```sh
node --test corpus/select.test.mjs
node corpus/upstream.mjs --select
```

The first command checks the pinned list, hardness ordering, quotas, determinism and the cost cap without touching the network. The second rebuilds `selection.json` with the new tiers, and lists every document it dropped in `excluded.json` with the reason: it failed to render, it is not self-contained, it needs the network, or it differs from itself between two loads in two separate tries; it needs Quarto and the pinned release in `sources.json`, so it is run by a maintainer when the corpus or the weights change.

The `engines` job repeats the browser comparison in Chromium, Firefox and WebKit over the whole tier, split across the same shards as the other jobs, with `OCTAVO_BROWSER` set to the engine. Every engine runs the same scenarios and the same checks, and failures are prefixed with the engine name.

On a pull request the subset runs on 2 shards per engine. One job renders the originals, and every other job uses that copy, which is cached until the pinned documents or `upstream.mjs` change. Browser captures of the subset's originals come from main as long as the verifier is the same. Browser verdicts from the last full run on main are reused when a document's original, output and verifier are all unchanged, so only changed outputs are compared again. The verifier's own tests run on a pull request only when the verifier, the corpus or the workflow changed, and always on main. The `Corpus` check passes only if every one of these jobs passed.

## Size baseline

`sizes.json` records the output size of every document at every level. `verify/corpus.mjs` fails when an output is more than 0.5% larger than its baseline, or when a document has none, and its report lists the change per category. The limit is about ten times the variation between two runs, which comes from ids that Quarto generates on each render.

The baseline never moves on its own. When a change in size is intended, download the reports of a full run, record them and commit `sizes.json` by itself:

```sh
gh run download <run> --pattern "engines-report-chromium-*" --dir out/reports
node corpus/sizes.mjs out/reports
```

## Hand-written fixtures

```
corpus/
  spec.mjs        what a document is, and validation
  specs.mjs       loads every docs/*.mjs
  docs/<topic>.mjs   one array of specs per topic
  build.mjs       writes .cache/<id>.html and manifest.json
  spec.test.mjs   checks the specs and the manifest (node --test corpus)
```

A document is an object:

```js
{
  id: "unused-rules-are-pruned",
  category: "css",
  tier: "subset",
  expect: { outcome: "optimizes", retains: [".shown{"], removes: [".gone0{"] },
  build: () => page(`<style>...</style>`, "<p class=shown>kept</p>"),
}
```

- `id` and `category` are lowercase words joined by hyphens. The id is unique and names the behavior, not the implementation.
- `build` takes no arguments, returns the document text and is deterministic. Pseudo-random content comes from `random(seed)` in `spec.mjs`, never from `Math.random` or the clock.
- `expect` states what Octavo promises, written before running anything:

| Outcome | Meaning | Count |
|---|---|---|
| `optimizes` | The output is smaller and renders identically in Chromium. `retains` lists text that must survive and `removes` lists text that must be gone, both checked on the `serve` output, where nothing is packed | 304 |
| `keeps` | Octavo finds nothing to gain and returns the file unchanged | 5 |
| `rejects` | The input is refused, with the error `not-html` or `not-self-contained` | 8 |
| `accepts` | Octavo may optimize the input or leave it as it was, but never rejects it. It suits real-world documents where the gain is not the point | 1 |

An `optimizes` document is compared in the browser unless it sets `browser: false`. 98 fixtures do: the 58 Quarto-shaped ones, which check through `retains` and `removes` which bundled libraries are removed, 25 scale documents that are too large to render meaningfully, and 15 others whose input is not a page a browser can compare.

When the runner disagrees with an expectation, the expectation stays and the disagreement is reported as an Octavo bug.

### Fonts with real features

`fonts.json` pins two open fonts from Google Fonts by URL and SHA-256: Fira Sans (static, hinted) and Inter (variable). `node corpus/build.mjs` downloads them into `.cache/fonts/` and verifies the hash. The fixtures in `docs/features.mjs` embed them to exercise tabular and old-style numbers, stylistic sets, small caps, fractions, superscripts and kerning. Both fonts are licensed under the SIL Open Font License, are used only as test input and are never committed.

## Sites

`sites.json` lists the Quarto websites and books that site mode (`octavo <directory>`) is tested on. `basic` is a fixture in this repository. The others are Quarto's own projects, downloaded at a pinned commit and checksum: examples, its development blog, and test projects from the Quarto CLI. Pages with R or Python output come from sites that commit their `_freeze` results, so no R, Python or Julia is needed to render them.

```sh
node verify/sites.mjs            # every site
node verify/sites.mjs blog book  # some of them
```

It renders each site, optimizes it with and without `--lossy-images`, compares every page, and types the listed searches into both copies. A search must return the same results and the same pixels, which covers text that a page shows only through `search.json`. CI runs it in Chromium, Firefox and WebKit. Pull requests use the scenarios of `--level exact` (desktop, mobile and JavaScript off), and main uses all of them.

## Quarto's test documents

`sources.json` pins a Quarto release by URL and SHA-256. `selection.json` lists every document in it that renders to self-contained HTML without R, Python or Julia and without project files, with its format (`html`, `slides` or `dashboard`) and tier. Because the list is committed, every run renders the same documents, and a document that fails to render is an error.

```sh
node corpus/upstream.mjs [--tier subset|full] [--jobs N] [--shard K/N]
node corpus/upstream.mjs --select
```

The first command renders the listed documents with Quarto into `.cache/rendered/` and writes `index.json`. `--shard` renders one share, which is how CI splits the full tier. The second command rebuilds `selection.json`: it extracts the example documents, renders each in its own format, and drops those that fail, need the network or are not self-contained, printing a count per reason. It is needed only when `sources.json` changes. Nothing rendered is committed, because the HTML depends on the Quarto version. Set `QUARTO` to the executable when it is not on `PATH`.

## Benchmark pages

`src/` holds small Quarto sources (articles, figures, tables, citations, dashboards, reveal.js decks, Plotly and SVG pages). The pages built with R need the matching R packages, such as ggplot2, gt, plotly, DT and dygraphs. `render.sh` renders them with Quarto into `html/train` and `html/test`, which are not committed. `verify/bench.mjs` runs Octavo over those renders and reports the size before and after and the time:

```sh
node verify/bench.mjs archive corpus/html/train corpus/html/test
```

## Running

```sh
cargo build --release
node corpus/build.mjs            # regenerate manifest.json and .cache
node corpus/build.mjs --check    # fail if manifest.json is out of date
node verify/corpus.mjs --tier subset --browser
node verify/corpus.mjs --tier full --browser --filter '^css-'
```

| Flag | Meaning |
|---|---|
| `--tier subset\|full` | Which tier to run. The default is `subset` |
| `--levels exact,serve,portable,archive` | Which levels to run. The default is `exact,serve,archive` for `subset` and all four for `full` |
| `--browser` | Compare each optimized page with the original in the engine named by `OCTAVO_BROWSER` |
| `--filter <regex>` | Run only documents whose id matches |
| `--jobs <n>` | Documents processed at once |
| `--shard K/N` | One share of the documents, matching the flag on `upstream.mjs` |
| `--no-upstream` | Skip Quarto's documents |
| `--binary <path>` | The Octavo binary to run |
| `--out <dir>` | Where the report is written. The default is `out/corpus` |

## What the runner checks

- The outcome matches the expectation, the error matches for rejected inputs, the output is never larger than the input, and `retains` and `removes` hold.
- With `--browser`, each optimized page is compared with the original in the scenarios defined in `verify/capture.mjs`: desktop light and dark, mobile, tablet, print, JavaScript off and animations on, plus an interaction sweep.
- A document that takes more than 100 times the corpus median time per byte, plus a fixed startup allowance, is run again once and fails if it is still over.
- The report lists size and time per document and level, compares each level with a naive minifier (comments and whitespace between tags removed) and with Brotli applied to the original, and totals the sizes by category and level. `report.md` and `report.json` are written to the output directory.
