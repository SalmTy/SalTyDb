# Brand assets

The SalTyDB mark is a **halite hopper crystal**. Salt (sodium chloride) crystallises in cubes, and
salt that grows fast forms "hopper" crystals: cubes with stepped, hollow faces. The cube is the
OLAP cube; its terraces are a consolidation hierarchy, drilling down to one leaf cell (in coral),
the cell a query reads.

## Files

| File | Use |
| --- | --- |
| `banner-dark@2x.png`, `banner-light@2x.png` | README banner, 2560×640 (shown at 1280×320), switched by the reader's theme |
| `social-preview-dark.png` | GitHub social preview, 1280×640 (the one in use) |
| `social-preview-light.png`, `social-preview-performance.png` | Alternative social previews, 1280×640 |
| `icon/saltydb-icon-dark.svg`, `icon/saltydb-icon-light.svg` | App icon on a rounded tile, dark and light |
| `icon/saltydb-icon-{64,128,180,192,256,512,1024}.png` | App icon (dark) as PNG; 180 for Apple touch icons, 192 and 512 for web app manifests |
| `icon/saltydb-favicon.svg`, `icon/favicon.ico`, `icon/saltydb-favicon-{16,32,48}.png` | Simplified icon for 16–48 px: the cube fills the tile, two terraces |
| `icon/saltydb-mark-dark.svg`, `icon/saltydb-mark-light.svg`, `icon/saltydb-mark-*-512.png` | The mark alone, on a transparent background (dark backgrounds / light backgrounds) |
| `sponsors/tier-{grain,crystal,hopper,feature}.svg` | Sponsor tier icons, drawn by `sponsors/generate.mjs`: the crystal as it grows, a grain of salt, a crystal with two terraces, the full hopper crystal down to the coral leaf cell, and the leaf cell alone for a one-time feature |

## Colours and type

| Name | Hex |
| --- | --- |
| Navy | `#0B2239` (gradient to `#06121F`) |
| Brine teal | `#2DD4BF` |
| Salt white | `#F7FBFF` |
| Coral | `#FF6B4A` |

The wordmark is set in Inter Display ExtraBold, with "Ty" in brine teal; other text in Inter.

## The social preview

GitHub reads the social preview from the repository's settings, not from a file in it: Settings →
General → Social preview → Edit → Upload an image, and choose `social-preview-dark.png`.
