cmake_minimum_required(VERSION 3.21)
project(reca-panel LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_AUTOMOC ON)

find_package(Qt6 6.5 REQUIRED COMPONENTS Gui Qml Quick WebEngineQuick)

qt_standard_project_setup(REQUIRES 6.5)

# Floating panels the agent fills with HTML.
qt_add_executable(reca-panel panel_main.cpp)

qt_add_qml_module(reca-panel
    URI RecaPanel
    VERSION 1.0
    SOURCES panelhost.cpp panelhost.hpp
    QML_FILES Panels.qml PanelWindow.qml
    NO_RESOURCE_TARGET_PATH
)

target_link_libraries(reca-panel PRIVATE Qt6::Gui Qt6::Qml Qt6::Quick Qt6::WebEngineQuick)

install(TARGETS reca-panel RUNTIME DESTINATION bin)
