if(CONFIG_HOTLINK_INTERNAL_TEST)
    set(source "internal.c")
elseif(CONFIG_HOTLINK_CLOCK_SWEEP)
    set(source "sweep.c")
else()
    set(source "peer.c")
endif()
idf_component_register(SRCS "${source}" INCLUDE_DIRS "."
    PRIV_REQUIRES esp_driver_spi esp_timer esp_driver_gpio)
