cmake_minimum_required(VERSION 3.24)
project(page_trial LANGUAGES CXX)
find_package(Qt6 6.11 REQUIRED COMPONENTS Widgets)
add_executable(page main.cpp page.manifest)
target_compile_features(page PRIVATE cxx_std_20)
target_compile_definitions(page PRIVATE NOMINMAX WIN32_LEAN_AND_MEAN)
target_link_libraries(page PRIVATE Qt6::Widgets "${CMAKE_CURRENT_SOURCE_DIR}/target/debug/provider.lib"
    uiautomationcore ole32 oleaut32 user32 advapi32 bcrypt userenv ws2_32 ntdll runtimeobject)
