"""Run in the QGIS 3 Python console with a vector layer selected."""

from qgis.PyQt.QtCore import QVariant
from qgis.core import (
    QgsFeature,
    QgsField,
    QgsGeometry,
    QgsPointXY,
    QgsProject,
    QgsVectorLayer,
)
from qgis.utils import iface

from geovoyant_geocode import Geocoder
from geovoyant_geocode.tables import COLUMNS, check_columns, fields


def geocode_layer(layer, column="address"):
    if not isinstance(layer, QgsVectorLayer):
        raise ValueError("Select a vector layer")
    check_columns(layer.fields().names(), column)
    client = Geocoder()
    output = QgsVectorLayer("Point?crs=EPSG:4326", "Geovoyant matches", "memory")
    provider = output.dataProvider()
    extra = [
        QgsField(name, QVariant.Double if i < 2 else QVariant.String)
        for i, name in enumerate(COLUMNS)
    ]
    if not provider.addAttributes([*layer.fields(), *extra]):
        raise RuntimeError("Could not create output fields")
    output.updateFields()
    for source in layer.getFeatures():
        value = source[column]
        result = (
            client.geocode(value) if isinstance(value, str) and value.strip() else None
        )
        attrs = fields(result)
        row = QgsFeature(output.fields())
        row.setAttributes([*source.attributes(), *attrs])
        if result:
            row.setGeometry(QgsGeometry.fromPointXY(QgsPointXY(*attrs[:2])))
        if not provider.addFeature(row):
            raise RuntimeError("Could not add a geocoded feature")
    output.updateExtents()
    QgsProject.instance().addMapLayer(output)
    return output


geocode_layer(iface.activeLayer(), "address")
