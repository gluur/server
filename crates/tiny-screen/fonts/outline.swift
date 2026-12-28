import CoreText
import Foundation
// Prints the outlines of the letters 32 to 126 with 1000 units per em: number, width, and the path.
let d = CTFontManagerCreateFontDescriptorsFromURL(URL(fileURLWithPath: CommandLine.arguments[1]) as CFURL) as! [CTFontDescriptor]
let f = CTFontCreateWithFontDescriptor(d[0], 1000, nil)
FileHandle.standardError.write("\(CTFontCopyFullName(f)) \(CTFontGetAscent(f)) cap \(CTFontGetCapHeight(f)) x \(CTFontGetXHeight(f))\n".data(using: .utf8)!)
for c in UInt16(32)...126 {
  var ch = c, g = CGGlyph(0)
  CTFontGetGlyphsForCharacters(f, &ch, &g, 1)
  let w = CTFontGetAdvancesForGlyphs(f, .horizontal, &g, nil, 1)
  var s = "\(c) \(Int(w.rounded()))"
  if let p = CTFontCreatePathForGlyph(f, g, nil) {
    s += " "
    let n = { (q: CGPoint) in "\(Int(q.x.rounded())) \(Int((-q.y).rounded()))" }
    p.applyWithBlock { e in let a = e.pointee.points
      switch e.pointee.type {
      case .moveToPoint: s += "M" + n(a[0])
      case .addLineToPoint: s += "L" + n(a[0])
      case .addQuadCurveToPoint: s += "Q" + n(a[0]) + " " + n(a[1])
      case .addCurveToPoint: s += "C" + n(a[0]) + " " + n(a[1]) + " " + n(a[2])
      default: s += "Z" }
    }
  }
  print(s)
}
