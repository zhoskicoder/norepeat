# The prompts of the six scenes

Each picture was made by a fresh helper agent of Claude Code. It got this start, and one of the six descriptions below:

> Build a scene in Blender (meters, Z up), as photo-realistic as you can: it should pass for a photo.
>
> If you want a light image, Blender comes with city, courtyard, forest, interior, night, studio, sunrise and sunset .exr.
>
> Deliver scene.blend, and a render of it as view.png (960x540, Cycles, 128 samples with denoising).
>
> Work economically, the way a person would want who pays for every token: think briefly, do not re-read things, and make at most 5 test pictures (640x360 is enough for them, 960x540 for the final one). Look at each picture yourself and correct what looks least real.

The Python side also got the path of Blender and "Build the scene with a Python script that you run in background Blender". The blendpeek side got the page in [`skills/blender/SKILL.md`](../../skills/blender/SKILL.md). Both were told to use only their tool, and not to look at the work of others. Each side was also asked for a few lines about what was hard.

The judges got both pictures of each scene, named A and B in random order, the descriptions, and this:

> For each scene decide: which of the two would a person more likely take for a real photo of what the brief describes? Realism of light, materials and shapes counts about two thirds, how well it follows the brief one third. Be strict and concrete, and always name one winner.

## The whisky

A whisky on a bar in the evening.

- Table: dark walnut boards with visible grain, thin gaps between the boards, and an uneven gloss from wear.
- Glass: a heavy rocks glass, 8.5 cm wide and 9.5 cm high, walls 3 mm, a base 1.5 cm thick, a rounded rim, and a band of cut vertical grooves all around its lower half.
- In it: amber whisky 3.5 cm deep that touches the glass without a gap, and one big clear ice cube of 4.5 cm, tilted, with soft edges and a slightly uneven surface, that stands out of the whisky.
- Left of the glass: a brass jigger, hollow, two cones joined at the waist, lightly brushed.
- Behind, out of focus: a round whisky bottle with shoulders, neck, cork stopper and paper label, two thirds full.
- Far behind, blurred into soft circles: 20 warm lights of different sizes.
- Light: dim and warm. A large soft light from behind on the left makes the whisky glow, a weak cool one fills from the right.
- Camera: 85 mm, a little above the table, close, focused on the ice, wide open so that the background is soft.

## The living room

A living room in late afternoon sun, as in an architecture magazine.

- Room: 6 x 5 and 2.8 high, white plaster walls with a fine texture, skirting boards, a floor of oak planks whose color and grain differ from plank to plank.
- Left wall: a window from floor to ceiling with four panes in thin black frames. Low warm sun falls through it onto the floor, the rug and the sofa. It is bright outside.
- Sofa: 2.2 wide, light gray woven fabric, two seat cushions, two back cushions, arms, short wooden legs, all soft and rounded. Three pillows in muted colors lean on its back.
- Rug: 2.4 x 1.7 of thick wool with a visible pile.
- Coffee table: round, walnut, three legs. On it two books and a ceramic vase with five dry branches.
- Floor lamp: thin brass pole, linen shade, switched on.
- A big plant in a clay pot with at least 30 leaves.
- A framed picture above the sofa.
- Camera: 26 mm, 1.3 high and level, with the sofa in the middle and the window at the left edge.

## The chess

A game of chess in progress, by the window.

- Board: 40 x 40 cm, 8 x 8 fields of light maple and dark walnut with visible grain, a walnut border and softly rounded edges, on an old oak table.
- Pieces: Staunton style, turned from light boxwood and from dark rosewood, with a slight gloss. The king is 9.5 cm high, the others in proportion, the knights carved as horse heads. 20 pieces stand on the board in a believable middle game.
- Beside the board: four captured pieces, one of them lying on its side, and an old analog chess clock of dark wood with two white dials and brass rims.
- Light: soft daylight from a window on the left, so that shadows fall to the right. The room behind is dim and out of focus.
- Camera: 85 mm, low, looking across the board, focused on the light king. The pieces in front and at the back are blurred.

## The camera

An old film camera on a desk.

- Camera: a 35 mm rangefinder of about 1960, 14 cm wide, 8 cm high and 3.5 cm deep without its lens. A body with rounded ends, covered in black grained leather, with top and bottom plates of satin chrome. On top a shutter dial with engraved marks, a release button, a film advance lever and an accessory shoe. In front a viewfinder window, a rangefinder window, and a lens 5 cm wide and 4 cm long with knurled rings and coated glass that mirrors the window.
- It stands on a closed notebook of brown leather with an elastic band, turned a little.
- Beside it: a roll of 35 mm film in its metal canister with some film pulled out, and a fountain pen.
- Table: old oak planks with visible grain and wear.
- Light: soft daylight from a window on the left, a little warm. The room behind is blurred.
- Camera: 85 mm, low and close, focused on the front of the lens, the background soft.

## The cabin

A small cabin by a lake at dusk.

- Cabin: 8 x 5 m with a gable roof, walls of dark vertical boards, a metal roof with standing seams, a large window front toward the lake, and a wooden terrace with two chairs. Warm light is on inside. Through the glass one sees a table, a lamp and a shelf.
- Ground: a meadow with uneven grass and some rocks, which falls gently to the water.
- Lake: calm water with small ripples that mirrors the cabin and the sky.
- Behind: a dense forest of conifers, and hills in the haze behind it.
- Light: the sky after sunset, blue above and a little orange at the horizon.
- Camera: 35 mm, 1.6 m above the water on the near side of the lake, the cabin a little right of the middle.

## The donut

A glazed donut for breakfast.

- Donut: a ring donut 9 cm wide and 3.5 cm high, slightly uneven, golden brown with a lighter band around its middle. Pink icing on top, smooth and glossy, runs down the sides in uneven drops.
- On the icing: about 120 sprinkles in six colors, short rods with round ends, that lie flat on it in all directions.
- It lies on a white ceramic plate 18 cm wide with a raised rim. On the plate are a few crumbs and three sprinkles.
- Behind it on the left: a coffee cup on a saucer, with black coffee in it and a teaspoon on the saucer. On the right a second donut with chocolate icing, out of focus.
- Table: a kitchen counter of pale marble with gray veins, polished. Under the plate lies a folded linen napkin.
- Behind, blurred: a kitchen wall of white tiles with a wooden shelf.
- Light: soft morning light from a window on the left, a little warm.
- Camera: 70 mm, a little above the table, close, focused on the front edge of the icing.
