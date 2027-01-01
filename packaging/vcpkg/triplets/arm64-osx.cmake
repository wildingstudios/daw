set(VCPKG_TARGET_ARCHITECTURE arm64)
set(VCPKG_CRT_LINKAGE dynamic)
set(VCPKG_LIBRARY_LINKAGE static)

set(VCPKG_CMAKE_SYSTEM_NAME Darwin)
set(VCPKG_OSX_ARCHITECTURES arm64)

# SVT-AV1 enables AVX-512 after probing the build machine, which breaks an
# Apple silicon build made on an Intel Mac.
set(VCPKG_CMAKE_CONFIGURE_OPTIONS -DENABLE_AVX512=OFF)
