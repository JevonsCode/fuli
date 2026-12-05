import AppKit
import Foundation
// usage: render <svg> <outdir> <frames>
let args = CommandLine.arguments
let svg = try! String(contentsOfFile: args[1], encoding: .utf8)
let out = args[2]
let frames = Int(args[3])!
// bar bottoms (anchor for vertical pulse) in the 512 viewBox
let bars: [(String, Double)] = [("fuli-bar--1", 316), ("fuli-bar--2", 331), ("fuli-bar--3", 319)]

func variant(_ t: Double?) -> String {
  var s = svg
  for (i, (cls, by)) in bars.enumerated() {
    var scale = 1.0
    if let t = t {
      let phase = 2 * Double.pi * (t - Double(i) * 0.18)
      scale = 0.45 + 0.55 * (0.5 + 0.5 * cos(phase))
    }
    let tf = String(format: " transform=\"translate(0 %.2f) scale(1 %.4f) translate(0 %.2f)\"", by, scale, -by)
    s = s.replacingOccurrences(of: "class=\"fuli-bar \(cls)\"", with: "class=\"fuli-bar \(cls)\"\(tf)")
  }
  return s
}

func render(_ svgText: String, size: Int, attention: Bool = false) -> Data {
  let mark = NSImage(data: svgText.data(using: .utf8)!)!
  let rep = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: size, pixelsHigh: size, bitsPerSample: 8,
    samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: size * 4, bitsPerPixel: 32)!
  NSGraphicsContext.saveGraphicsState()
  NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)
  let S = Double(size)
  // Plate fills the full canvas (old disc filled ~90%); mark fills ~84% of the plate.
  let inset = S * 0.04
  let plate = NSRect(x: inset, y: inset, width: S - 2 * inset, height: S - 2 * inset)
  let radius = plate.width * 0.24
  let path = NSBezierPath(roundedRect: plate, xRadius: radius, yRadius: radius)
  NSColor.white.setFill(); path.fill()
  NSColor(white: 0.0, alpha: 0.18).setStroke(); path.lineWidth = max(1, S / 44); path.stroke()
  let m = plate.width * 0.86
  let r = NSRect(x: (S - m) / 2, y: (S - m) / 2, width: m, height: m)
  mark.draw(in: r, from: .zero, operation: .sourceOver, fraction: 1)
  if attention {
    // "Needs you": an amber dot with a white ring in the top-right corner.
    let d = S * 0.38
    let dot = NSRect(x: S - d - S * 0.01, y: S - d - S * 0.01, width: d, height: d)
    NSColor.white.setFill(); NSBezierPath(ovalIn: dot).fill()
    NSColor(srgbRed: 0.91, green: 0.55, blue: 0.13, alpha: 1).setFill()
    NSBezierPath(ovalIn: dot.insetBy(dx: d * 0.16, dy: d * 0.16)).fill()
  }
  NSGraphicsContext.restoreGraphicsState()
  return rep.representation(using: .png, properties: [:])!
}

func rgba(_ png: Data, size: Int) -> Data {
  let rep = NSBitmapImageRep(data: png)!
  var d = Data(capacity: size * size * 4)
  for y in 0..<size { for x in 0..<size {
    let c = rep.colorAt(x: x, y: y)!.usingColorSpace(.deviceRGB)!
    let a = c.alphaComponent
    // straight (un-premultiplied) RGBA
    d.append(contentsOf: [c.redComponent, c.greenComponent, c.blueComponent, a].map { UInt8(max(0, min(255, ($0 * 255).rounded()))) })
  }}
  return d
}

for size in [32] {
  let png = render(variant(nil), size: size)
  try! png.write(to: URL(fileURLWithPath: "\(out)/fuli-tray-\(size).png"))
  try! rgba(png, size: size).write(to: URL(fileURLWithPath: "\(out)/fuli-tray-\(size).rgba"))
  let att = render(variant(nil), size: size, attention: true)
  try! att.write(to: URL(fileURLWithPath: "\(out)/fuli-tray-\(size)-attention.png"))
  try! rgba(att, size: size).write(to: URL(fileURLWithPath: "\(out)/fuli-tray-\(size)-attention.rgba"))
  var all = Data()
  for f in 0..<frames {
    let p = render(variant(Double(f) / Double(frames)), size: size)
    if size == 32 { try! p.write(to: URL(fileURLWithPath: "\(out)/fuli-tray-\(size)-busy-\(f).png")) }
    all.append(rgba(p, size: size))
  }
  try! all.write(to: URL(fileURLWithPath: "\(out)/fuli-tray-\(size)-busy.rgba"))
}
