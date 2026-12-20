# Sun, shadows and sky

## The sun

The scene's first **DirectionalLight3D** lights everything from the
direction it points to (its -Z axis). Its color and energy set the light.

**Shadow** (Inspector, off by default): things cast shadows in its light.
Shadows reach 40 m from the camera; the shadow map's size follows the
quality tier (Low 512, Medium 1024, High 2048, Ultra 4096 texels). With the classic look, edges are softened over one texel; the modern
look's **Shadow Softness** blurs them wider on the GPU (see below). In full shadow a surface keeps only its ambient
light (and its emission).

Shadows are drawn by both renderers. On the software renderer they cost
time (the scene is drawn once more from the sun, and shadowed pixels test
the map), so the setting is off unless you turn it on. Scenes without it
render exactly as before.

```
(name: "sun", kind: Light(color: (1, 0.95, 0.85), intensity: 1.1, range: 0, shadow: true), rot: (-0.5, 0.3, 0.15, 0.8)),
```

## The sky

A **WorldEnvironment** node draws the sky where nothing else is:

- **Gradient**: Top, Horizon and Ground colors, and the sun's disk (Sun
  Size in degrees, 0 = none) where the DirectionalLight3D shines from. Far
  away things fade into the Horizon color.
- **Panorama**: a PNG all around the world (equirectangular: twice as wide
  as high).
- **Energy**: brightness.

```
(name: "env", kind: WorldEnvironment(sky: Gradient(top: (0.22, 0.42, 0.75), horizon: (0.7, 0.78, 0.86), ground: (0.3, 0.28, 0.25), sun_size: 2), energy: 1)),
(name: "env", kind: WorldEnvironment(sky: Panorama("sky/day.png"))),
```

The editor's 3D view shows the sky and the shadows as the game does.

## The look

The WorldEnvironment's **Look** section sets how light becomes the final
picture. **New 3D scenes and new WorldEnvironment nodes use the modern
look**, and a new 3D scene also starts with a DirectionalLight3D "Sun" with
shadows on. Older scenes keep the classic look (nothing written means
classic) until you press **Modern** in the Inspector.

| Setting | What it does | Modern | Renderer |
|---|---|---|---|
| Tonemap: Filmic (ACES) | Light is added in linear color (sRGB textures and colors are converted), then the ACES curve rolls bright parts off softly instead of clipping them. | on | both |
| Exposure | Brightness before the curve. | 1 | both |
| Sky Ambient | Ambient light from the sky: surfaces facing up take the sky's top color, sideways the horizon, down the ground (a panorama: its average up, around and down). 0 = the flat ambient. | 1 | both |
| Shadow Softness | Wider, smooth shadow edges (12 rotated samples, normal-offset so walls get no acne). | 1.5 | GPU |
| SSAO | Corners and creases get darker (screen-space ambient occlusion). | 0.8 | GPU |
| SSAO Radius | How far SSAO looks, in meters. | 0.5 | GPU |
| Bloom | Bright parts (sun disk, emission, highlights) glow. | 0.3 | GPU |
| Bloom Threshold | How bright a part must be to glow. | 1 | GPU |
| FXAA | Smooths jagged edges. | on | GPU |

The **Classic** preset turns everything off: the picture is exactly as
before (and the software renderer is fastest). On the software renderer the
filmic curve costs nothing extra (a 256-entry table per frame); the GPU-only
settings are simply not drawn there.

With the filmic tonemap the GPU also lights materials physically (GGX
highlights, metals reflect the sky by Fresnel), and a material's **Normal
Texture** (Material editor, or a model's own normal map) adds surface
detail on the GPU.

```
(name: "env", kind: WorldEnvironment(sky: Gradient(top: (0.22, 0.42, 0.75), horizon: (0.7, 0.78, 0.86), ground: (0.3, 0.28, 0.25), sun_size: 2), energy: 1,
    tonemap: Aces, exposure: 1, sky_ambient: 1, shadow_softness: 1.5, ssao: 0.8, ssao_radius: 0.5, bloom: 0.3, bloom_threshold: 1, fxaa: true)),
```

Only settings that differ from the classic look are written to the file.

The editor's 3D view is drawn on the GPU too (Editor Settings → *3D View →
Draw on the GPU*, on by default), so it shows soft shadows, SSAO, bloom and
the rest as the game does; without a usable GPU it falls back to the
software renderer.
