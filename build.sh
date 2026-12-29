#!/bin/bash

# Build script for bootCAN
# Generates releases for Windows (.exe) and macOS (.dmg)

set -e  # Exit on error

# Colors for output
RED='\033[0;31m'
GREEN='\033[0;32m'
YELLOW='\033[1;33m'
NC='\033[0m' # No Color

# Function to print colored output
print_info() {
    echo -e "${GREEN}[INFO]${NC} $1"
}

print_warn() {
    echo -e "${YELLOW}[WARN]${NC} $1"
}

print_error() {
    echo -e "${RED}[ERROR]${NC} $1"
}

# Check if we're in the right directory
if [ ! -f "package.json" ] || [ ! -d "src-tauri" ]; then
    print_error "Please run this script from the project root directory"
    exit 1
fi

# Extract version from package.json
VERSION=$(grep -o '"version": "[^"]*"' package.json | cut -d'"' -f4)
if [ -z "$VERSION" ]; then
    print_error "Failed to extract version from package.json"
    exit 1
fi
print_info "Building version: $VERSION"

# Create releases directory
RELEASES_DIR="releases"
mkdir -p "$RELEASES_DIR"

# Detect platform
PLATFORM=$(uname -s)
print_info "Detected platform: $PLATFORM"

# Function to build for macOS (Apple silicon only)
build_macos() {
    print_info "Building for macOS..."

    # Also builds the frontend
    npm run tauri build -- --target aarch64-apple-darwin

    local dmg="src-tauri/target/aarch64-apple-darwin/release/bundle/dmg/bootCAN_${VERSION}_aarch64.dmg"
    if [ ! -f "$dmg" ]; then
        print_error "The build made no $dmg"
        exit 1
    fi
    cp "$dmg" "$RELEASES_DIR/"

    print_info "macOS build complete! The DMG is in the $RELEASES_DIR directory"
}

# Function to build for Windows
build_windows() {
    print_info "Building for Windows..."
    
    # Check if we're on macOS (cross-compilation)
    if [ "$PLATFORM" = "Darwin" ]; then
        print_warn "Cross-compiling for Windows from macOS requires additional setup."
        print_warn "You may need to install the Windows target: rustup target add x86_64-pc-windows-msvc"
        print_warn "For best results, consider building on Windows or using GitHub Actions."
    fi
    
    # Build frontend
    print_info "Building frontend..."
    npm run build
    
    # Build Tauri app for Windows
    print_info "Building Tauri app for Windows..."
    npm run tauri build -- --target x86_64-pc-windows-msvc
    
    # Copy Windows installer/exe to releases directory
    print_info "Copying Windows releases..."
    
    # Copy MSI installer (Tauri generates with version in filename)
    if [ -d "src-tauri/target/x86_64-pc-windows-msvc/release/bundle/msi" ]; then
        cp "src-tauri/target/x86_64-pc-windows-msvc/release/bundle/msi/"*.msi "$RELEASES_DIR/" 2>/dev/null || true
        print_info "Copied MSI installer(s)"
    fi
    
    # Copy NSIS installer (Tauri generates with version in filename)
    if [ -d "src-tauri/target/x86_64-pc-windows-msvc/release/bundle/nsis" ]; then
        cp "src-tauri/target/x86_64-pc-windows-msvc/release/bundle/nsis/"*.exe "$RELEASES_DIR/" 2>/dev/null || true
        print_info "Copied NSIS installer(s)"
    fi
    
    # Also copy the standalone .exe if available
    if [ -f "src-tauri/target/x86_64-pc-windows-msvc/release/bootcan.exe" ]; then
        cp "src-tauri/target/x86_64-pc-windows-msvc/release/bootcan.exe" "$RELEASES_DIR/" 2>/dev/null || true
    fi
    
    print_info "Windows build complete! Installer/EXE files are in the $RELEASES_DIR directory"
}

# Function to build for current platform
build_current() {
    if [ "$PLATFORM" = "Darwin" ]; then
        build_macos
    elif [ "$PLATFORM" = "Linux" ]; then
        print_error "Linux builds are not currently configured"
        exit 1
    else
        print_error "Unknown platform: $PLATFORM"
        exit 1
    fi
}

# Parse command line arguments
case "${1:-}" in
    macos|mac|darwin)
        build_macos
        ;;
    windows|win)
        build_windows
        ;;
    all)
        print_info "Building for all platforms..."
        if [ "$PLATFORM" = "Darwin" ]; then
            build_macos
            build_windows
        else
            print_warn "Building 'all' is optimized for macOS. Building for current platform only."
            build_current
        fi
        ;;
    *)
        print_info "Building for current platform: $PLATFORM"
        print_info "Usage: ./build.sh [macos|windows|all]"
        build_current
        ;;
esac

print_info "Build process complete! Check the $RELEASES_DIR directory for output files."

