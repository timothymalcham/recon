#!/bin/sh
# Builds dist/Recon.app for macOS and signs it.
#
#   packaging/macos/bundle.sh
#       An ad hoc signature. The app runs on this Mac; Gatekeeper refuses it
#       on any other, because nothing says who made it.
#
#   SIGN_IDENTITY="Developer ID Application: Your Name (TEAMID)" packaging/macos/bundle.sh
#       Signed with your Developer ID certificate, which must be in the keychain.
#       `security find-identity -v -p codesigning` lists the ones you have.
#
#   SIGN_IDENTITY="..." NOTARY_PROFILE=recon packaging/macos/bundle.sh
#       Also sends the app to Apple to be notarized, staples the ticket to it,
#       and makes dist/Recon-<version>.dmg, signed, notarized and stapled.
#       Store the profile once with:
#         xcrun notarytool store-credentials recon --apple-id <you> --team-id <TEAMID>
#       (it asks for an app-specific password and keeps it in the keychain).
#
# Other settings: BUNDLE_ID (default dev.recon.Recon), DMG=1 (make the disk
# image even without notarizing), FEATURES (cargo features, for a build that
# a script can drive).
#
# The build is for the machine it runs on: Apple silicon here. An Intel or
# universal build needs the x86_64-apple-darwin target and `lipo`.
set -eu

root=$(cd "$(dirname "$0")/../.." && pwd)
cd "$root"
here=packaging/macos
version=$(/usr/bin/awk -F'"' '/^\[workspace.package\]/{f=1} f && /^version/{print $2; exit}' Cargo.toml)
bundle_id=${BUNDLE_ID:-dev.recon.Recon}
identity=${SIGN_IDENTITY:--}
app=dist/Recon.app

echo "== building Recon $version"
if [ -n "${FEATURES:-}" ]; then
	cargo build --profile dist -p recon-app --features "$FEATURES"
else
	cargo build --profile dist -p recon-app
fi

echo "== assembling $app"
# Only ever this one folder, inside the repository.
if [ -d "$app" ]; then
	/bin/rm -r "$root/dist/Recon.app"
fi
/bin/mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
/bin/cp target/dist/recon-app "$app/Contents/MacOS/Recon"
/bin/cp "$here/Recon.icns" "$app/Contents/Resources/Recon.icns"
/usr/bin/sed -e "s/__VERSION__/$version/g" -e "s/__BUNDLE_ID__/$bundle_id/g" "$here/Info.plist" > "$app/Contents/Info.plist"
/usr/bin/printf 'APPL????' > "$app/Contents/PkgInfo"
/usr/bin/plutil -lint "$app/Contents/Info.plist" > /dev/null

# The hardened runtime is on for every signature, the ad hoc one too, so
# that what is tried here behaves as the signed app will. Recon needs no
# entitlements: it runs no generated code and loads no libraries of others.
if [ "$identity" = "-" ]; then
	echo "== signing ad hoc (no Developer ID given: this build is for this Mac only)"
	/usr/bin/codesign --force --options runtime --sign - "$app"
else
	echo "== signing as $identity"
	/usr/bin/codesign --force --options runtime --timestamp --sign "$identity" "$app"
fi
/usr/bin/codesign --verify --deep --strict "$app"

dmg=dist/Recon-$version.dmg
make_dmg() {
	stage=$(/usr/bin/mktemp -d)
	/bin/cp -R "$app" "$stage/"
	/bin/ln -s /Applications "$stage/Applications"
	/usr/bin/hdiutil create -quiet -volname Recon -srcfolder "$stage" -ov -format UDZO "$dmg"
	/bin/rm -r "$stage"
}

if [ -n "${NOTARY_PROFILE:-}" ]; then
	if [ "$identity" = "-" ]; then
		echo "NOTARY_PROFILE needs SIGN_IDENTITY: Apple notarizes only what a Developer ID signed" >&2
		exit 1
	fi
	echo "== notarizing the app"
	zip=$(/usr/bin/mktemp -d)/Recon.zip
	/usr/bin/ditto -c -k --keepParent "$app" "$zip"
	/usr/bin/xcrun notarytool submit "$zip" --keychain-profile "$NOTARY_PROFILE" --wait
	/usr/bin/xcrun stapler staple "$app"
	echo "== making and notarizing $dmg"
	make_dmg
	/usr/bin/codesign --force --timestamp --sign "$identity" "$dmg"
	/usr/bin/xcrun notarytool submit "$dmg" --keychain-profile "$NOTARY_PROFILE" --wait
	/usr/bin/xcrun stapler staple "$dmg"
	/usr/sbin/spctl --assess --type execute -vv "$app"
elif [ -n "${DMG:-}" ]; then
	echo "== making $dmg (not notarized)"
	make_dmg
fi

echo "== done"
/usr/bin/codesign -dv "$app" 2>&1 | /usr/bin/grep -E '^(Identifier|Signature|TeamIdentifier|CodeDirectory)' || true
/usr/bin/du -sh "$app" | /usr/bin/awk '{print "size " $1}'
