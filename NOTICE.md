# Parabible API server

Copyright © 2026 James Cuénod and contributors.

The server and its search index are available under the GNU Affero General
Public License, version 3 only (AGPL-3.0-only). See LICENSE for the terms.
When distributing an image, offer the corresponding source for that build
alongside it, including the manifests, lockfile and build scripts.

## Fonts and artwork

- SBL BibLit 1.00 is copyright © 2003 and 2009 John Hudson, Tiro Typeworks.
  The Hebrew layout logic also credits Ralph Hancock and John Hudson.
  SBL BibLit is a trademark of the Society of Biblical Literature. The
  bundled licence permits free non-commercial use. Commercial use requires
  a separate licence. See SBL_BLit.LICENSE.txt and its redistribution terms.
  It is a separate file, in assets/fonts, and is not part of the program.
- Ubuntu Regular, Medium and Bold are copyright © 2011 Canonical Ltd.
  They are distributed under the Ubuntu Font Licence 1.0 in UFL.txt.
- The preview cards use the Parabible logo. No trademark rights are granted.

The font notices are in assets/fonts and src/preview/assets in the source
tree. The image installs them with this file, LICENSE and THIRD-PARTY.txt under
/usr/share/doc/parabible-server.

## Dependencies and data

THIRD-PARTY.txt is generated from the locked packages for the build platform,
including Swagger UI and bundled native libraries. To produce it locally
after building, run `python3 scripts/license_notices.py > target/THIRD-PARTY.txt`.

Text and lexicon artifacts are supplied separately. Preserve their own notices
and licences when passing them on. The sample includes NOTICE.md and
lemmas.LICENSE.txt.
