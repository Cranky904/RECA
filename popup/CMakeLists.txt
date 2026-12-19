cmake_minimum_required(VERSION 3.21)
project(reca-popup LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_AUTOMOC ON)

find_package(Qt6 6.5 REQUIRED COMPONENTS Gui Qml Quick QuickShapes)
find_package(LayerShellQt REQUIRED)

qt_standard_project_setup(REQUIRES 6.5)

qt_add_executable(reca-popup main.cpp)

qt_add_qml_module(reca-popup
    URI Reca
    VERSION 1.0
    SOURCES bridge.cpp bridge.hpp
    QML_FILES Overlay.qml Glass.qml Spark.qml Waveform.qml
    NO_RESOURCE_TARGET_PATH
)

target_link_libraries(reca-popup PRIVATE Qt6::Gui Qt6::Qml Qt6::Quick Qt6::QuickShapes LayerShellQt::Interface)
install(TARGETS reca-popup RUNTIME DESTINATION bin)
