# Notes for agents

## If browser comparisons start to flake, look here first

Suspect #187 before anything else. It removed the lock that kept every other page from loading while the verifier confirmed a difference (`confirmed` and `Slots` in `verify/verify.mjs`).

- When a comparison finds a difference, both pages are reloaded up to three times. The difference is dropped if either page also disagrees with its own reloads.
- Those reloads now run beside other pages. A busier machine can make a page vary more between loads.
- Look for a self-test with a deliberate change that is sometimes not caught ("expected … to be detected"), a difference that comes and goes between runs of the same commit, or captures that time out.

To test the suspicion, run the same comparison with `OCTAVO_PAGES=1`, which loads one page at a time. If the flake stops, bring back the exclusive confirmation from before #187.

Do not loosen a check, widen a tolerance or skip a scenario to make a flake go away without asking the maintainer about that exact change.
