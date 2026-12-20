# The prompts of the three scenes

Each picture was made by a fresh helper agent of Claude Code. It got this start, and one of the three descriptions below:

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
