import AppKit
import Foundation

// Usage: swift installer/macos/render_dmg_background.swift <out_tiff_path> [version] [icns_path]
let args = CommandLine.arguments
guard args.count >= 2 else {
    fputs("Usage: render_dmg_background.swift <out_tiff_path> [version] [icns_path]\n", stderr)
    exit(2)
}

let outPath = args[1]
let version = args.count >= 3 ? args[2] : "0.1.2"
let icnsPath = args.count >= 4 ? args[3] : ""

let width: CGFloat = 660.0
let height: CGFloat = 420.0

@inline(__always)
func appKitY(_ finderY: CGFloat) -> CGFloat {
    return height - finderY
}

func drawCenteredText(
    _ text: String,
    centerX: CGFloat,
    finderCenterY: CGFloat,
    attributes: [NSAttributedString.Key: Any]
) {
    let nsText = text as NSString
    let size = nsText.size(withAttributes: attributes)
    let origin = NSPoint(x: centerX - size.width * 0.5, y: appKitY(finderCenterY) - size.height * 0.5)
    nsText.draw(at: origin, withAttributes: attributes)
}

func renderRepresentation(scale: Int, appIcon: NSImage?) -> NSBitmapImageRep {
    let pxW = Int(width) * scale
    let pxH = Int(height) * scale
    guard let rep = NSBitmapImageRep(
        bitmapDataPlanes: nil,
        pixelsWide: pxW,
        pixelsHigh: pxH,
        bitsPerSample: 8,
        samplesPerPixel: 4,
        hasAlpha: true,
        isPlanar: false,
        colorSpaceName: .calibratedRGB,
        bytesPerRow: 0,
        bitsPerPixel: 0
    ) else {
        fputs("Failed to allocate NSBitmapImageRep at \(scale)x\n", stderr)
        exit(1)
    }
    rep.size = NSSize(width: width, height: height)

    guard let ctx = NSGraphicsContext(bitmapImageRep: rep) else {
        fputs("Failed to create NSGraphicsContext at \(scale)x\n", stderr)
        exit(1)
    }

    NSGraphicsContext.saveGraphicsState()
    NSGraphicsContext.current = ctx
    let cg = ctx.cgContext
    cg.setShouldAntialias(true)
    cg.setAllowsAntialiasing(true)
    cg.interpolationQuality = .high

    // 1. Soft alabaster Liquid Glass vertical gradient (#FAF9FC -> #EFEFF5)
    let colorSpace = CGColorSpace(name: CGColorSpace.sRGB)!
    let bgGradient = CGGradient(
        colorsSpace: colorSpace,
        colors: [
            NSColor(srgbRed: 0xFA / 255.0, green: 0xF9 / 255.0, blue: 0xFC / 255.0, alpha: 1.0).cgColor,
            NSColor(srgbRed: 0xEF / 255.0, green: 0xEF / 255.0, blue: 0xF5 / 255.0, alpha: 1.0).cgColor,
        ] as CFArray,
        locations: [0.0, 1.0]
    )!
    cg.drawLinearGradient(
        bgGradient,
        start: CGPoint(x: 0, y: height),
        end: CGPoint(x: 0, y: 0),
        options: []
    )

    // Subtle warm Solar amber radial glow centered near (330, finder_y=90)
    let glowCenter = CGPoint(x: 330.0, y: appKitY(90.0))
    let glowGradient = CGGradient(
        colorsSpace: colorSpace,
        colors: [
            NSColor(srgbRed: 0xF5 / 255.0, green: 0xA9 / 255.0, blue: 0x39 / 255.0, alpha: 0.11).cgColor,
            NSColor(srgbRed: 0xF5 / 255.0, green: 0xA9 / 255.0, blue: 0x39 / 255.0, alpha: 0.04).cgColor,
            NSColor(srgbRed: 0xF5 / 255.0, green: 0xA9 / 255.0, blue: 0x39 / 255.0, alpha: 0.0).cgColor,
        ] as CFArray,
        locations: [0.0, 0.45, 1.0]
    )!
    cg.drawRadialGradient(
        glowGradient,
        startCenter: glowCenter,
        startRadius: 0.0,
        endCenter: glowCenter,
        endRadius: 310.0,
        options: [.drawsAfterEndLocation]
    )

    // 2. Top brand header centered around finder_y = 50
    let titleAttrs: [NSAttributedString.Key: Any] = [
        .font: NSFont.systemFont(ofSize: 18.0, weight: .semibold),
        .foregroundColor: NSColor(srgbRed: 0x18 / 255.0, green: 0x18 / 255.0, blue: 0x1C / 255.0, alpha: 1.0),
    ]
    let badgeText = "v\(version)"
    let badgeAttrs: [NSAttributedString.Key: Any] = [
        .font: NSFont.monospacedSystemFont(ofSize: 11.0, weight: .medium),
        .foregroundColor: NSColor(srgbRed: 0xB4 / 255.0, green: 0x65 / 255.0, blue: 0x09 / 255.0, alpha: 1.0),
    ]
    let titleStr = "Solar Browser" as NSString
    let titleSize = titleStr.size(withAttributes: titleAttrs)
    let badgeStr = badgeText as NSString
    let badgeTextSize = badgeStr.size(withAttributes: badgeAttrs)
    let badgeW = badgeTextSize.width + 14.0
    let badgeH: CGFloat = 21.0
    let iconSize: CGFloat = appIcon != nil ? 26.0 : 0.0
    let iconGap: CGFloat = appIcon != nil ? 9.0 : 0.0
    let badgeGap: CGFloat = 9.0
    let totalHeaderW = iconSize + iconGap + titleSize.width + badgeGap + badgeW
    var cursorX = (width - totalHeaderW) * 0.5
    let headerCenterY = appKitY(50.0)

    if let icon = appIcon {
        icon.draw(in: NSRect(x: cursorX, y: headerCenterY - iconSize * 0.5, width: iconSize, height: iconSize))
        cursorX += iconSize + iconGap
    }
    titleStr.draw(at: NSPoint(x: cursorX, y: headerCenterY - titleSize.height * 0.5), withAttributes: titleAttrs)
    cursorX += titleSize.width + badgeGap

    let badgeRect = NSRect(x: cursorX, y: headerCenterY - badgeH * 0.5, width: badgeW, height: badgeH)
    let badgePath = NSBezierPath(roundedRect: badgeRect, xRadius: badgeH * 0.5, yRadius: badgeH * 0.5)
    NSColor(srgbRed: 0xF5 / 255.0, green: 0xA9 / 255.0, blue: 0x39 / 255.0, alpha: 0.16).setFill()
    badgePath.fill()
    NSColor(srgbRed: 0xC6 / 255.0, green: 0x74 / 255.0, blue: 0x0C / 255.0, alpha: 0.22).setStroke()
    badgePath.lineWidth = 0.75
    badgePath.stroke()
    badgeStr.draw(
        at: NSPoint(
            x: badgeRect.midX - badgeTextSize.width * 0.5,
            y: badgeRect.midY - badgeTextSize.height * 0.5
        ),
        withAttributes: badgeAttrs
    )

    // 3. Two frosted glass drop-well cards centered at (180, finder_y=216) and (480, finder_y=216)
    let cardW: CGFloat = 168.0
    let cardH: CGFloat = 172.0
    let cardRadius: CGFloat = 28.0
    let cardCenterY = appKitY(216.0)
    for centerX in [CGFloat(180.0), CGFloat(480.0)] {
        let cardRect = NSRect(
            x: centerX - cardW * 0.5,
            y: cardCenterY - cardH * 0.5,
            width: cardW,
            height: cardH
        )
        let cardPath = NSBezierPath(roundedRect: cardRect, xRadius: cardRadius, yRadius: cardRadius)

        cg.saveGState()
        cg.setShadow(
            offset: CGSize(width: 0.0, height: -4.0),
            blur: 14.0,
            color: NSColor(calibratedRed: 0.08, green: 0.08, blue: 0.14, alpha: 0.06).cgColor
        )
        NSColor(calibratedWhite: 1.0, alpha: 0.72).setFill()
        cardPath.fill()
        cg.restoreGState()

        // Subtle outer border
        NSColor(calibratedRed: 0.1, green: 0.1, blue: 0.14, alpha: 0.08).setStroke()
        cardPath.lineWidth = 1.0
        cardPath.stroke()

        // Soft inner top highlight
        let innerRect = cardRect.insetBy(dx: 1.25, dy: 1.25)
        let innerPath = NSBezierPath(roundedRect: innerRect, xRadius: cardRadius - 1.25, yRadius: cardRadius - 1.25)
        NSColor(calibratedWhite: 1.0, alpha: 0.55).setStroke()
        innerPath.lineWidth = 0.8
        innerPath.stroke()
    }

    // 4. Directional arrow pill centered at (330, finder_y=205)
    let arrowCenterY = appKitY(205.0)
    let pillW: CGFloat = 76.0
    let pillH: CGFloat = 36.0
    let pillRect = NSRect(
        x: 330.0 - pillW * 0.5,
        y: arrowCenterY - pillH * 0.5,
        width: pillW,
        height: pillH
    )
    let pillPath = NSBezierPath(roundedRect: pillRect, xRadius: 18.0, yRadius: 18.0)
    NSColor(srgbRed: 0xC6 / 255.0, green: 0x74 / 255.0, blue: 0x0C / 255.0, alpha: 0.10).setFill()
    pillPath.fill()
    NSColor(srgbRed: 0xC6 / 255.0, green: 0x74 / 255.0, blue: 0x0C / 255.0, alpha: 0.18).setStroke()
    pillPath.lineWidth = 0.9
    pillPath.stroke()

    let arrowPath = NSBezierPath()
    arrowPath.lineWidth = 2.6
    arrowPath.lineCapStyle = .round
    arrowPath.lineJoinStyle = .round
    arrowPath.move(to: NSPoint(x: 312.0, y: arrowCenterY))
    arrowPath.line(to: NSPoint(x: 348.0, y: arrowCenterY))
    arrowPath.move(to: NSPoint(x: 339.0, y: arrowCenterY + 8.5))
    arrowPath.line(to: NSPoint(x: 348.0, y: arrowCenterY))
    arrowPath.line(to: NSPoint(x: 339.0, y: arrowCenterY - 8.5))
    NSColor(srgbRed: 0xC6 / 255.0, green: 0x74 / 255.0, blue: 0x0C / 255.0, alpha: 1.0).setStroke()
    arrowPath.stroke()

    // 5. Footer instructions
    drawCenteredText(
        "Drag Solar to Applications to install",
        centerX: width * 0.5,
        finderCenterY: 356.0,
        attributes: [
            .font: NSFont.systemFont(ofSize: 13.0, weight: .medium),
            .foregroundColor: NSColor(srgbRed: 0x3A / 255.0, green: 0x3A / 255.0, blue: 0x44 / 255.0, alpha: 1.0),
        ]
    )
    drawCenteredText(
        "macOS 14.0+ · Apple Silicon · Embedded Chromium 158",
        centerX: width * 0.5,
        finderCenterY: 378.0,
        attributes: [
            .font: NSFont.systemFont(ofSize: 11.0, weight: .regular),
            .foregroundColor: NSColor(srgbRed: 0x7A / 255.0, green: 0x7A / 255.0, blue: 0x86 / 255.0, alpha: 1.0),
        ]
    )

    NSGraphicsContext.restoreGraphicsState()
    return rep
}

let appIcon: NSImage? = {
    guard !icnsPath.isEmpty, FileManager.default.fileExists(atPath: icnsPath) else {
        return nil
    }
    return NSImage(contentsOfFile: icnsPath)
}()

let rep1x = renderRepresentation(scale: 1, appIcon: appIcon)
let rep2x = renderRepresentation(scale: 2, appIcon: appIcon)

guard let tiffData = NSBitmapImageRep.representationOfImageReps(
    in: [rep1x, rep2x],
    using: .tiff,
    properties: [.compressionMethod: NSBitmapImageRep.TIFFCompression.lzw]
) else {
    fputs("Failed to encode multi-representation LZW TIFF\n", stderr)
    exit(1)
}

let outURL = URL(fileURLWithPath: outPath)
try FileManager.default.createDirectory(
    at: outURL.deletingLastPathComponent(),
    withIntermediateDirectories: true
)
try tiffData.write(to: outURL, options: .atomic)
print("Rendered HiDPI DMG background TIFF: \(outPath) (\(tiffData.count) bytes, 1x+2x)")
