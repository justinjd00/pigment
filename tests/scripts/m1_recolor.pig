# M1: recolor the eyes and mouth of the line-art face; prove nothing else moved.
page = load("lines.png")
features = lines(page) & bbox(28, 30, 40, 40) | name("features")
house = palette(#7a3b2e, #ffffff, #000000)
page | recolor(features, to=#7a3b2e)
     | check(unchanged_outside(features), palette_in(features, house))
     | save("out/face_recolored.png")
