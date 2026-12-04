# M0: cut the face out of the line-art fixture.
page = load("lines.png")
page | crop(24, 24, 48, 48) | save("out/face.png")
